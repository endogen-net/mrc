use protocol::interfaces::queue::QueuedSubmission;
use super::tests::{request, state, trace, session as fixture_session};
use super::*;
use serde_json::json;

fn queued_state(directory: &Path) -> Shared {
    let shared = state(directory);
    let mut state = shared.lock().unwrap();
    state.queue =
        Some(mrc_queue::submissions::Store::open(&directory.join("submissions.sqlite")).unwrap());
    let marker=directory.join("collection-id");
    if !marker.exists(){let id=state.queue.as_mut().unwrap().create_queue().unwrap();std::fs::write(marker,id).unwrap();}
    state.max_active = 1;
    drop(state);
    shared
}
fn fixture_collection(directory:&Path)->String{std::fs::read_to_string(directory.join("collection-id")).unwrap()}
fn queued(n: u8, directory: &Path, delay: &str, exit: &str) -> QueuedSubmission {
    QueuedSubmission {text:format!("prompt {n}"),
        origin_id: None,
        queue_id:fixture_collection(directory),
        mailbox: true,
        invocation: Invocation {
            reporting_component: None,
            retention: Default::default(),
            endpoint: protocol::interfaces::invocation::Endpoint {
                client: None,
                ssh: None,
                discovery: None,
                command: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    "cat > \"$1\"; printf '%s\\n' \"$2\" >>\"$3\"; sleep \"$4\"; exit \"$5\""
                        .into(),
                    "fixture".into(),
                    directory.join(format!("{n}.json")).display().to_string(),
                    n.to_string(),
                    directory.join("order").display().to_string(),
                    delay.into(),
                    exit.into(),
                ],
            },
            cwd: None,
            payload: json!({"protocol":"mrc-component","version":1,"trace_id":trace(n),"operation":"run","input":{"prompt":format!("prompt {n}"),"actor":{"kind":"user"},"submission":{"path":"queue","previous_trace_id":null,"previous_interaction_id":null},"selection":{"session":"session"}},"config":{"opaque":"preserved"}}),
        },
    }
}
// An external owner supplies the continuation bytes. Host must preserve them.
fn prepared(directory:&Path,next:u8)->QueuedSubmission{
    let mut p=queued(1,directory,"0","0");
    p.invocation.payload["trace_id"]=json!(trace(next));
    p.invocation.payload["input"]["prompt"]=json!("owner-prepared continuation");
    p.invocation.payload["input"]["submission"]["previous_trace_id"]=json!(trace(1));p
}
fn abandon_command(directory:&Path,exit:&str)->Command{
    let mut acknowledgement=prepared(directory,90).invocation;
    acknowledgement.payload["operation"]=json!("recover");
    *acknowledgement.endpoint.args.last_mut().unwrap()=exit.into();
    Command::QueueAbandon{session_id:std::fs::read_to_string(directory.join("units.session-id")).unwrap(),previous:trace(1),acknowledgement,restorable:prepared(directory,91)}
}
fn status(shared: &Shared,collection:&str) -> QueueStatus {
    let collection=collection.to_string();
    let reply = dispatch(
        shared,
        request(
            90,
            Command::QueueStatus{queue_id:collection.clone(),after_number:0,limit:16},
        ),
    );
    let Reply::Queue { status } = reply else {
        panic!("queue status")
    };
    status.validate().unwrap();
    status
}
async fn wait_idle(shared: &Shared) {
    tokio::time::timeout(std::time::Duration::from_secs(4), async {
        loop {
            {
                let state = shared.lock().unwrap();
                if state
                    .activities
                    .values()
                    .all(|a| a.info.state == ActivityState::Exited&&a.info.mailbox_retirement!=Some(MailboxRetirement::Pending))
                    && state.queue_enabled.is_empty()
                {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn collection_is_independent_from_session_and_autostart_never_selects_a_lane() {
    let dir=tempfile::tempdir().unwrap();let shared=queued_state(dir.path());
    let Reply::QueueData{result:protocol::interfaces::queue::SubmissionResult::Created{queue_id}}=dispatch(&shared,request(80,Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueCreate{name:None}}))else{panic!("create")};
    assert_eq!(uuid::Uuid::parse_str(&queue_id).unwrap().get_version_num(),4);
    let mut package=queued(1,dir.path(),"0","0");package.queue_id=queue_id.clone();
    assert!(serde_json::to_value(&package).unwrap().get("session_id").is_none());
    dispatch(&shared,request(1,Command::QueueAppend{submission:package}));
    assert!(matches!(dispatch(&shared,request(81,Command::QueueAutostart{queue_id:queue_id.clone(),on:true})),Reply::Queue{..}));
    assert!(shared.lock().unwrap().units.units().is_empty());
    assert!(matches!(dispatch(&shared,request(82,Command::QueueStart{queue_id:queue_id.clone(),session_id:queue_id.clone()})),Reply::Error{code,..} if code.as_str()=="not_found"));
    let Reply::SessionOpened{session_id}=dispatch(&shared,request(83,Command::OpenSession{}))else{panic!("session")};
    assert!(matches!(dispatch(&shared,request(84,Command::QueueStart{queue_id:queue_id.clone(),session_id:session_id.clone()})),Reply::Queue{..}));
    wait_idle(&shared).await;
    let Reply::Activity{activity,queued,..}=dispatch(&shared,request(85,Command::Inspect{invocation_id:trace(1)}))else{panic!("activity")};
    assert!(queued);assert_eq!(activity.session_id,Some(session_id));
    assert!(matches!(dispatch(&shared,request(86,Command::QueueStatus{queue_id:queue_id.clone(),after_number:0,limit:16})),Reply::Queue{status} if status.queue_id==queue_id && status.pending_count==0));
}

#[tokio::test]
async fn two_collections_share_one_explicit_fifo_session() {
    let dir=tempfile::tempdir().unwrap();let shared=queued_state(dir.path());let session=fixture_session(&shared);
    let first=fixture_collection(dir.path());let Reply::QueueData{result:protocol::interfaces::queue::SubmissionResult::Created{queue_id:second}}=dispatch(&shared,request(80,Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueCreate{name:None}}))else{panic!("create")};
    let mut one=queued(1,dir.path(),"0.1","0");one.queue_id=first.clone();
    let mut two=queued(2,dir.path(),"0","0");two.queue_id=second.clone();
    dispatch(&shared,request(1,Command::QueueAppend{submission:one}));dispatch(&shared,request(2,Command::QueueAppend{submission:two}));
    dispatch(&shared,request(81,Command::QueueStart{queue_id:first,session_id:session.clone()}));
    dispatch(&shared,request(82,Command::QueueStart{queue_id:second,session_id:session.clone()}));
    assert_eq!(shared.lock().unwrap().units.waiting(&session).len(),1);
    assert!(!dir.path().join("2.json").exists());wait_idle(&shared).await;
    let order=std::fs::read_to_string(dir.path().join("order")).unwrap();assert_eq!(order.lines().collect::<Vec<_>>(),vec!["1","2"]);
}

#[tokio::test]
async fn confirmed_failure_consumes_only_the_failed_item_and_stops_continuation() {
    let dir = tempfile::tempdir().unwrap();
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());let session=fixture_session(&shared);
    for n in [1, 2] {
        assert!(matches!(
            dispatch(
                &shared,
                request(
                    n,
                    Command::QueueAppend {
                        submission: queued(n, dir.path(), "0.03", if n == 1 { "7" } else { "0" })
                    }
                )
            ),
            Reply::Queue { .. }
        ));
    }
    dispatch(
        &shared,
        request(
            90,
            Command::QueueAutostart {
                queue_id:collection.clone(),
                on: true,
            },
        ),
    );
    let initial = status(&shared,&collection);
    assert!(!initial.enabled);
    assert_eq!(initial.pending_count, 2);
    assert!(initial.active.is_empty());
    dispatch(
        &shared,
        request(
            90,
            Command::QueueStart {session_id:session.clone(),
                queue_id:collection.clone(),
            },
        ),
    );
    dispatch(
        &shared,
        request(
            91,
            Command::QueueStart {session_id:session.clone(),
                queue_id:collection.clone(),
            },
        ),
    );
    wait_idle(&shared).await;
    assert_eq!(
        std::fs::read_to_string(dir.path().join("order")).unwrap(),
        "1\n"
    );
    let end = status(&shared,&collection);
    assert_eq!(end.pending_count, 1);
    assert!(!end.autostart);
    assert!(end.fault.as_deref().unwrap().contains("failed"));
    assert!(!end.enabled);
    assert!(end.unresolved_handoffs.is_empty());
    assert!(!dir.path().join("2.json").exists());
    dispatch(&shared,request(92,Command::QueueStart{queue_id:collection.clone(),session_id:session.clone()}));
    wait_idle(&shared).await;
    assert_eq!(status(&shared,&collection).pending_count,0);
    // Original client input and configuration survive. Only common output fields
    // are composed at admission; no Queue identity reaches the child.
    let value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("2.json")).unwrap()).unwrap();
    assert_eq!(
        value["input"],
        queued(2, dir.path(), "0.03", "0").invocation.payload["input"]
    );
    assert_eq!(value["config"]["opaque"], "preserved");
    assert!(
        value
            .get("output_targets")
            .is_none_or(|targets| targets.as_array().unwrap().is_empty())
    );
    assert_eq!(value["result_delivery"], "targets");
    dispatch(
        &shared,
        request(
            3,
            Command::QueueAppend {
                submission: queued(3, dir.path(), "0", "0"),
            },
        ),
    );
    assert!(!status(&shared,&collection).enabled);
    assert_eq!(status(&shared,&collection).pending_count, 1);
}
#[tokio::test]
async fn queue_append_during_activity_does_not_change_autostart_or_launch_work() {
    let dir = tempfile::tempdir().unwrap();
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());let session=fixture_session(&shared);
    let first = queued(1, dir.path(), "0.06", "0");
    dispatch(
        &shared,
        request(
            1,
            Command::Submit {
                invocation: first.invocation,
                session_id:Some(session.clone()),
                mailbox: true,
                required_registrations: vec![],
            },
        ),
    );
    dispatch(
        &shared,
        request(
            2,
            Command::QueueAppend {
                submission: queued(2, dir.path(), "0", "0"),
            },
        ),
    );
    assert!(!status(&shared,&collection).autostart);
    assert!(!status(&shared,&collection).enabled);
    dispatch(
        &shared,
        request(
            90,
            Command::QueueAutostart {
                queue_id:collection.clone(),
                on: true,
            },
        ),
    );
    wait_idle(&shared).await;
    assert_eq!(
        std::fs::read_to_string(dir.path().join("order")).unwrap(),
        "1\n"
    );
    assert_eq!(status(&shared,&collection).pending_count, 1);
    assert!(status(&shared,&collection).autostart);
    dispatch(
        &shared,
        request(
            90,
            Command::QueueStart {session_id:session.clone(),
                queue_id:collection.clone(),
            },
        ),
    );
    wait_idle(&shared).await;
    assert_eq!(
        std::fs::read_to_string(dir.path().join("order")).unwrap(),
        "1\n2\n"
    );
}
#[tokio::test]
async fn queue_stop_steers_without_cancelling_and_retains_item_after_settlement() {
    let dir = tempfile::tempdir().unwrap();
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());let session=fixture_session(&shared);
    for n in [1, 2] {
        dispatch(
            &shared,
            request(
                n,
                Command::QueueAppend {
                    submission: queued(n, dir.path(), "0.12", "0"),
                },
            ),
        );
    }
    dispatch(
        &shared,
        request(
            90,
            Command::QueueAutostart {
                queue_id:collection.clone(),
                on: true,
            },
        ),
    );
    assert!(status(&shared,&collection).active.is_empty()); // on is not start
    dispatch(
        &shared,
        request(
            90,
            Command::QueueStart {session_id:session.clone(),
                queue_id:collection.clone(),
            },
        ),
    );
    super::unit_tests::ready(&shared,1).await;
    dispatch(
        &shared,
        request(
            90,
            Command::QueueStop {command:RuntimeControl::Steering{text:"owner prepared stop and handoff".into()},
                queue_id:collection.clone(),
            },
        ),
    );
    let stopping = status(&shared,&collection);
    assert!(!stopping.autostart);
    assert_eq!(stopping.items[0].state, "stopping");
    let observed=shared.lock().unwrap().activities[&trace(1).to_string()].mailbox.clone().unwrap();
    super::unit_tests::until(||matches!(observed.reply(),Reply::Mailbox{pending,..} if pending.len()==1)).await;
    {
        let state = shared.lock().unwrap();
        let a = state.activities.get(&trace(1).to_string()).unwrap();
        assert!(!a.cancel.is_cancelled());
        let Reply::Mailbox { pending, .. } = a.mailbox.as_ref().unwrap().reply() else {
            panic!()
        };
        assert!(
            pending[0].command["type"]=="steering" && pending[0].command["text"].as_str().unwrap().contains("handoff")
        );
    }
    assert!(matches!(dispatch(&shared, request(90, Command::QueueStart {session_id:session.clone(),
        queue_id:collection.clone()
    })), Reply::Error { .. })); // Never duplicate a still-stopping execution.
    wait_idle(&shared).await;
    let stopped = status(&shared,&collection);
    assert_eq!(stopped.unresolved_handoffs, vec![trace(1)]);
    assert_eq!(stopped.fault.as_deref(), Some("completion unconfirmed"));
    let product = serde_json::to_string(&stopped).unwrap();
    assert!(!product.contains("/queue")); // Commands belong to client presentation.
    assert_eq!(stopped.items[0].state, "interrupted");
    assert_eq!(stopped.pending_count, 1);
    assert!(matches!(
        dispatch(
            &shared,
            request(
                90,
                Command::QueueResume{session_id:fixture_session(&shared),previous:trace(1),submission:prepared(dir.path(),90)}
            )
        ),
        Reply::Queue { .. }
    ));
    wait_idle(&shared).await;
    let sent: serde_json::Value = serde_json::from_slice(
        &std::fs::read(dir.path().join("1.json")).unwrap()).unwrap();
    let prompt = sent["input"]["prompt"].as_str().unwrap();
    assert_eq!(prompt,"owner-prepared continuation");
    assert!(!status(&shared,&collection).autostart);
    assert_eq!(status(&shared,&collection).pending_count, 1);
    assert!(!dir.path().join("2.json").exists());
}
#[tokio::test]
async fn queue_autostart_off_finishes_current_and_start_can_run_one() {
    let dir = tempfile::tempdir().unwrap();
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());let session=fixture_session(&shared);
    for n in [1, 2, 3] {
        dispatch(
            &shared,
            request(
                n,
                Command::QueueAppend {
                    submission: queued(n, dir.path(), "0.04", "0"),
                },
            ),
        );
    }
    dispatch(
        &shared,
        request(
            90,
            Command::QueueAutostart {
                queue_id:collection.clone(),
                on: true,
            },
        ),
    );
    dispatch(
        &shared,
        request(
            90,
            Command::QueueStart {session_id:session.clone(),
                queue_id:collection.clone(),
            },
        ),
    );
    dispatch(
        &shared,
        request(
            90,
            Command::QueueAutostart {
                queue_id:collection.clone(),
                on: false,
            },
        ),
    );
    wait_idle(&shared).await;
    assert_eq!(status(&shared,&collection).pending_count, 2);
    assert!(status(&shared,&collection).unresolved_handoffs.is_empty());
    dispatch(
        &shared,
        request(
            90,
            Command::QueueStart {session_id:session.clone(),
                queue_id:collection.clone(),
            },
        ),
    );
    wait_idle(&shared).await;
    assert_eq!(status(&shared,&collection).pending_count, 1);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("order")).unwrap(),
        "1\n2\n"
    );
}
#[tokio::test]
async fn queue_restart_keeps_pending_and_handoff_bytes_but_never_replays() {
    let dir = tempfile::tempdir().unwrap();
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());
    let original = queued(1, dir.path(), "0", "0");
    dispatch(
        &shared,
        request(
            1,
            Command::QueueAppend {
                submission: original.clone(),
            },
        ),
    );
    dispatch(
        &shared,
        request(
            2,
            Command::QueueAppend {
                submission: queued(2, dir.path(), "0", "0"),
            },
        ),
    );
    let extracted = shared
        .lock()
        .unwrap()
        .queue
        .as_mut()
        .unwrap()
        .take(&collection)
        .unwrap()
        .unwrap();
    assert_eq!(extracted.0, trace(1));
    drop(shared);
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());
    let snapshot = status(&shared,&collection);
    assert!(!snapshot.enabled);
    assert_eq!(snapshot.pending_count, 1);
    assert_eq!(snapshot.unresolved_handoffs, vec![trace(1)]);
    assert!(snapshot.active.is_empty());
    assert!(!dir.path().join("1.json").exists());
    assert!(!dir.path().join("2.json").exists());
    let mut bytes = Vec::new();
    loop {
        let Reply::QueueData{result:protocol::interfaces::queue::SubmissionResult::Bytes{
            offset,
            total_bytes,
            bytes: chunk,
            handoff: true,
            ..
        }} = dispatch(
            &shared,
            request(
                90,
                Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueRead{
                    queue_id:collection.clone(),
                    invocation_id: trace(1),
                    offset: bytes.len(),
                    max_bytes: 31,
                }},
            ),
        )
        else {
            panic!("read handoff")
        };
        assert_eq!(offset, bytes.len());
        bytes.extend(chunk);
        if bytes.len() == total_bytes {
            break;
        }
    }
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        serde_json::to_value(original).unwrap()
    );
    assert!(shared.lock().unwrap().activities.is_empty());
}
#[tokio::test]
async fn queue_disabled_and_admission_refusal_are_explicit() {
    let dir = tempfile::tempdir().unwrap();
    let disabled = state(dir.path());let collection="missing".to_string();
    assert!(
        matches!(dispatch(&disabled,request(1,Command::QueueStatus{queue_id:collection.clone(),after_number:0,limit:16})),Reply::Error{code,uncertain:false} if code.as_str()=="queue_unconfigured")
    );
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());let session=fixture_session(&shared);
    let submission = queued(1, dir.path(), "0", "0");
    dispatch(
        &shared,
        request(
            1,
            Command::QueueAppend {
                submission: submission.clone(),
            },
        ),
    );
    dispatch(
        &shared,
        request(
            1,
            Command::Submit {
                invocation: submission.invocation,
                session_id:Some(session.clone()),
                mailbox: true,
                required_registrations: vec![],
            },
        ),
    );
    wait_idle(&shared).await;
    dispatch(
        &shared,
        request(
            90,
            Command::QueueStart {session_id:session.clone(),
                queue_id:collection.clone(),
            },
        ),
    );
    let snapshot = status(&shared,&collection);
    assert!(!snapshot.enabled);
    assert_eq!(snapshot.pending_count, 0);
    assert!(snapshot.fault.is_some());
    assert_eq!(snapshot.unresolved_handoffs, vec![trace(1)]);
}

#[tokio::test]
async fn queue_owner_refuses_competing_storage_and_duplicate_append_without_losing_data() {
    let dir = tempfile::tempdir().unwrap();
    let mut store =
        mrc_queue::submissions::Store::open(&dir.path().join("requests.sqlite")).unwrap();
    let collection=store.create_queue().unwrap();std::fs::write(dir.path().join("collection-id"),&collection).unwrap();
    assert!(mrc_queue::submissions::Store::open(&dir.path().join("requests.sqlite")).is_err());
    let mut package = queued(1, dir.path(), "0", "0");
    package.invocation.payload["input"]["prompt"] = json!("Ω".repeat(200));
    package.text="Ω".repeat(200);
    store.append(trace(1), &package).unwrap();
    assert!(store.append(trace(1), &package).is_err());
    let snapshot = store.snapshot(&collection).unwrap();
    assert_eq!(snapshot.count, 1);
    assert_eq!(snapshot.items[0].prompt_prefix, "Ω".repeat(160));
    assert!(snapshot.items[0].prompt_truncated);
    assert_eq!(store.snapshot("other-session").err().unwrap().kind(),io::ErrorKind::NotFound);
    assert_eq!(
        std::fs::metadata(dir.path().join("requests.sqlite"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[tokio::test]
async fn queue_admitted_item_remains_durable_until_confirmed_settlement() {
    let dir = tempfile::tempdir().unwrap();
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());let session=fixture_session(&shared);
    dispatch(
        &shared,
        request(
            1,
            Command::QueueAppend {
                submission: queued(1, dir.path(), "0.1", "0"),
            },
        ),
    );
    dispatch(
        &shared,
        request(
            90,
            Command::QueueStart {session_id:session.clone(),
                queue_id:collection.clone(),
            },
        ),
    );
    // Admission must NOT remove the durable recovery copy.
    {
        let mut state = shared.lock().unwrap();
        assert_eq!(
            state
                .queue
                .as_mut()
                .unwrap()
                .snapshot(&collection)
                .unwrap()
                .unresolved,
            vec![trace(1)]
        );
    }
    let live = status(&shared,&collection);
    assert!(live.unresolved_handoffs.is_empty());
    assert!(live.fault.is_none());
    assert!(matches!(
        dispatch(
            &shared,
            request(
                90,
                Command::QueueStart {session_id:session.clone(),
                    queue_id:collection.clone()
                }
            )
        ),
        Reply::Error { .. }
    ));
    wait_idle(&shared).await;
    assert!(status(&shared,&collection).unresolved_handoffs.is_empty());
    let mut state = shared.lock().unwrap();
    assert!(
        state
            .queue
            .as_mut()
            .unwrap()
            .snapshot(&collection)
            .unwrap()
            .unresolved
            .is_empty()
    );
}

#[tokio::test]
async fn queue_resume_admits_owner_prepared_bytes_without_changing_autostart() {
    let dir = tempfile::tempdir().unwrap();
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());
    dispatch(
        &shared,
        request(
            1,
            Command::QueueAppend {
                submission: queued(1, dir.path(), "0", "0"),
            },
        ),
    );
    shared
        .lock()
        .unwrap()
        .queue
        .as_mut()
        .unwrap()
        .take(&collection)
        .unwrap();
    drop(shared);
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());
    assert!(!status(&shared,&collection).enabled);
    assert!(matches!(
        dispatch(
            &shared,
            request(
                90,
                Command::QueueResume{session_id:fixture_session(&shared),previous:trace(1),submission:prepared(dir.path(),90)}
            )
        ),
        Reply::Queue { .. }
    ));
    assert!(!status(&shared,&collection).autostart);
    wait_idle(&shared).await;
    assert!(!status(&shared,&collection).autostart);
    let sent: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("1.json")).unwrap()).unwrap();
    assert_ne!(sent["trace_id"], json!(trace(1)));
    assert_eq!(sent["input"]["actor"], json!({"kind":"user"}));
    assert_eq!(
        sent["input"]["submission"]["previous_trace_id"],
        json!(trace(1))
    );
    let prompt = sent["input"]["prompt"].as_str().unwrap();
    assert_eq!(prompt,"owner-prepared continuation");
    assert!(status(&shared,&collection).unresolved_handoffs.is_empty());
}

#[tokio::test]
async fn queue_abandon_preserves_pending_and_stays_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());let session=fixture_session(&shared);
    for n in [1, 2] {
        dispatch(
            &shared,
            request(
                n,
                Command::QueueAppend {
                    submission: queued(n, dir.path(), "0", "0"),
                },
            ),
        );
    }
    shared
        .lock()
        .unwrap()
        .queue
        .as_mut()
        .unwrap()
        .take(&collection)
        .unwrap();
    let Reply::Queue { status: initial } = dispatch(
        &shared,
        request(
            90,
            abandon_command(dir.path(),"0"),
        ),
    ) else {
        panic!("abandon");
    };
    assert!(!initial.enabled);
    assert_eq!(initial.pending_count, 1);
    assert_eq!(initial.unresolved_handoffs, vec![trace(1)]); // Keep bytes until acknowledgement.
    assert!(matches!(
        dispatch(
            &shared,
            request(
                90,
                Command::QueueStart {session_id:session.clone(),
                    queue_id:collection.clone()
                }
            )
        ),
        Reply::Error { .. }
    ));
    wait_idle(&shared).await;
    let final_status = status(&shared,&collection);
    assert!(!final_status.enabled);
    assert_eq!(final_status.pending_count, 1);
    assert!(final_status.unresolved_handoffs.is_empty());
    assert!(final_status.fault.is_none());
    let sent: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("1.json")).unwrap()).unwrap();
    assert_eq!(sent["operation"], "recover");
    assert_eq!(
        sent["input"]["submission"]["previous_trace_id"],
        json!(trace(1))
    );
    assert_ne!(sent["trace_id"], json!(trace(1)));
    assert!(!dir.path().join("2.json").exists()); // Never drain pending work.
}

#[tokio::test]
async fn queue_abandon_failed_acknowledgement_retains_original() {
    let dir = tempfile::tempdir().unwrap();
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());
    dispatch(
        &shared,
        request(
            1,
            Command::QueueAppend {
                submission: queued(1, dir.path(), "0", "1"),
            },
        ),
    );
    shared
        .lock()
        .unwrap()
        .queue
        .as_mut()
        .unwrap()
        .take(&collection)
        .unwrap();
    dispatch(
        &shared,
        request(
            90,
            abandon_command(dir.path(),"1"),
        ),
    );
    wait_idle(&shared).await;
    let snapshot = status(&shared,&collection);
    assert!(!snapshot.enabled);
    assert_eq!(snapshot.unresolved_handoffs, vec![trace(1)]);
    assert_eq!(snapshot.fault.as_deref(), Some(
        "abandon acknowledgement failed or unconfirmed; original handoff retained"
    ));
    assert!(!serde_json::to_string(&snapshot).unwrap().contains("/queue"));
    let mut state = shared.lock().unwrap();
    assert!(
        state
            .queue
            .as_mut()
            .unwrap()
            .unresolved(&collection, trace(1))
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn queue_numbers_soft_delete_restore_edit_and_empty_reset() {
    let dir = tempfile::tempdir().unwrap();
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());let session=fixture_session(&shared);
    for n in [1, 2, 3] {
        dispatch(
            &shared,
            request(
                n,
                Command::QueueAppend {
                    submission: queued(n, dir.path(), "0", "0"),
                },
            ),
        );
    }
    dispatch(
        &shared,
        request(
            90,
            Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueDelete{
                queue_id:collection.clone(),
                number: 2,
            }},
        ),
    );
    let list = status(&shared,&collection);
    assert_eq!(list.items[1].position, 2);
    assert_eq!(list.items[1].state, "deleted");
    assert_eq!(list.pending_count, 2);
    dispatch(
        &shared,
        request(
            4,
            Command::QueueAppend {
                submission: queued(4, dir.path(), "0", "0"),
            },
        ),
    );
    assert_eq!(status(&shared,&collection).items[3].position, 4);
    dispatch(
        &shared,
        request(
            90,
            Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueRestore{
                queue_id:collection.clone(),
                number: 2,
            }},
        ),
    );
    dispatch(
        &shared,
        request(
            90,
            Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueReplace{
                queue_id:collection.clone(),number:2,expected_trace_id:trace(2),expected_text:"prompt 2".into(),
                submission:{let mut p=queued(2,dir.path(),"0","0");p.text="changed".into();p},
            }},
        ),
    );
    assert_eq!(status(&shared,&collection).items[1].prompt_prefix, "changed");
    dispatch(
        &shared,
        request(
            90,
            Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueDelete{
                queue_id:collection.clone(),
                number: 3,
            }},
        ),
    );
    dispatch(
        &shared,
        request(
            90,
            Command::QueueAutostart {
                queue_id:collection.clone(),
                on: true,
            },
        ),
    );
    dispatch(
        &shared,
        request(
            90,
            Command::QueueStart {session_id:session.clone(),
                queue_id:collection.clone(),
            },
        ),
    );
    wait_idle(&shared).await;
    assert_eq!(
        std::fs::read_to_string(dir.path().join("order")).unwrap(),
        "1\n2\n4\n"
    );
    assert!(status(&shared,&collection).items.is_empty());
    dispatch(
        &shared,
        request(
            5,
            Command::QueueAppend {
                submission: queued(5, dir.path(), "0", "0"),
            },
        ),
    );
    assert_eq!(status(&shared,&collection).items[0].position, 1);
    assert!(status(&shared,&collection).active.is_empty());
}

#[tokio::test]
async fn queue_stop_diagnostics_follow_acceptance_ack_and_confirmed_settlement() {
    let dir = tempfile::tempdir().unwrap();
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());let session=fixture_session(&shared);
    let socket = dir.path().join("output.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let read = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut result = vec![];
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).await.unwrap() == 0 {
                break;
            }
            let record: protocol::output::Record = serde_json::from_str(&line).unwrap();
            assert_eq!(record.component, "mrcd");
            assert_eq!(record.surface, "queue.stop");
            let event: QueueStopEvent = serde_json::from_value(record.values[""].clone()).unwrap();
            result.push(event);
        }
        result
    });
    dispatch(
        &shared,
        request(
            1,
            Command::QueueAppend {
                submission: queued(1, dir.path(), "0.2", "0"),
            },
        ),
    );
    dispatch(
        &shared,
        request(
            90,
            Command::QueueStart {session_id:session.clone(),
                queue_id:collection.clone(),
            },
        ),
    );
    super::unit_tests::ready(&shared,1).await;
    {
        let mut state = shared.lock().unwrap();
        state.activities.get_mut(&trace(1).to_string()).unwrap().output_targets=vec![serde_json::from_value(json!({"id":"stop","socket_path":socket,"select":{"kinds":["lifecycle"],"components":["mrcd"],"surfaces":["queue.stop"],"fields":[""]}})).unwrap()];
    }
    dispatch(
        &shared,
        request(
            90,
            Command::QueueStop {command:RuntimeControl::Steering{text:"owner prepared stop and handoff".into()},
                queue_id:collection.clone(),
            },
        ),
    );
    let stop = shared
        .lock()
        .unwrap()
        .activities
        .get(&trace(1).to_string())
        .unwrap()
        .stop_control
        .unwrap();
    let mailbox=shared.lock().unwrap().activities.get(&trace(1).to_string()).unwrap().mailbox.clone().unwrap();
    super::unit_tests::until(||matches!(mailbox.reply(),Reply::Mailbox{pending,..} if pending.len()==1)).await;
    assert!(mailbox.ack(&[stop]).is_ok());
    // Host retains consumption until it records the transition, then explicitly
    // releases the receipt. Acknowledgements must not be replayed after release.
    tokio::time::timeout(std::time::Duration::from_secs(2),async {
        loop {
            if shared.lock().unwrap().activities.get(&trace(1).to_string()).unwrap().stop_control.is_none(){break;}
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }).await.unwrap();
    super::unit_tests::until(||matches!(mailbox.reply(),Reply::Mailbox{pending,acknowledged,..} if pending.is_empty()&&acknowledged.is_empty())).await;
    wait_idle(&shared).await;
    let events = tokio::time::timeout(std::time::Duration::from_secs(3), read)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        events
            .iter()
            .map(|e| serde_json::to_value(e.phase).unwrap())
            .collect::<Vec<_>>(),
        vec![
            json!("requested"),
            json!("steering_accepted"),
            json!("steering_consumed"),
            json!("stopped")
        ]
    );
    assert!(events[..3].iter().all(|e| e.settlement.is_none()));
    assert_eq!(events[3].settlement.as_ref().unwrap().exit_code, Some(0));
    assert_eq!(status(&shared,&collection).unresolved_handoffs, vec![trace(1)]);
}

#[test]
fn queue_origin_query_covers_pending_extracted_interrupted_deleted_and_settled(){
    let dir=tempfile::tempdir().unwrap();let state=queued_state(dir.path());let collection=fixture_collection(dir.path());let other=state.lock().unwrap().queue.as_mut().unwrap().create_queue().unwrap();let origin=trace(81);
    let mut package=queued(1,dir.path(),"0","0");package.origin_id=Some(origin);
    let present=|state:&Shared,session:&str|match dispatch(state,request(99,Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueContainsOrigin{queue_id:session.into(),origin_id:origin}})){
        Reply::QueueData{result:protocol::interfaces::queue::SubmissionResult::Origin{present,..}}=>present,_=>panic!("origin lookup"),
    };
    assert!(!present(&state,&collection));
    dispatch(&state,request(1,Command::QueueAppend{submission:package}));assert!(present(&state,&collection));assert!(!present(&state,&other));
    {
        let mut state=state.lock().unwrap();let q=state.queue.as_mut().unwrap();
        assert!(q.take(&collection).unwrap().is_some());assert!(q.contains_origin(&collection,origin).unwrap());
        q.interrupted(trace(1)).unwrap();assert!(q.contains_origin(&collection,origin).unwrap());
        q.append(trace(2),&queued(2,dir.path(),"0","0")).unwrap();
        let mut restorable=queued(3,dir.path(),"0","0");restorable.origin_id=Some(origin);q.abandon(trace(1),&restorable).unwrap();assert!(!q.contains_origin(&collection,origin).unwrap());
        q.delete(&collection,1,true).unwrap();assert!(q.contains_origin(&collection,origin).unwrap());
        let (restored,package)=q.take(&collection).unwrap().unwrap();
        assert_ne!(restored,trace(1));assert_eq!(package.origin_id,Some(origin));
        q.settled(restored).unwrap();assert!(!q.contains_origin(&collection,origin).unwrap());
    }
}

#[tokio::test]
async fn queue_pages_enumerate_every_item_and_read_original_content() {
    let dir = tempfile::tempdir().unwrap();
    let shared = queued_state(dir.path());let collection=fixture_collection(dir.path());
    let prompt = "Original\nαβ🦀 ".repeat(100);
    for n in 1..=35 {
        let mut submission = queued(n, dir.path(), "0", "0");
        submission.invocation.payload["input"]["prompt"] = json!(prompt);
        submission.text=prompt.clone();
        assert!(matches!(dispatch(&shared, request(n, Command::QueueAppend { submission })), Reply::Queue {..}));
    }
    let mut after_number = 0;
    let mut positions = Vec::new();
    loop {
        let Reply::Queue { status } = dispatch(&shared, request(90, Command::QueueStatus {
            queue_id:collection.clone(), after_number, limit: 16,
        })) else { panic!("queue page"); };
        status.validate().unwrap();
        assert_eq!(status.pending_count, 35);
        assert!(!status.enabled && !status.autostart && status.active.is_empty());
        assert!(status.items.len() <= 16);
        for item in &status.items {
            assert!(item.prompt_truncated);
            assert_eq!(item.prompt_prefix, prompt.chars().take(160).collect::<String>());
            positions.push(item.position);
        }
        if !status.more { break; }
        after_number = status.items.last().unwrap().position;
    }
    assert_eq!(positions, (1..=35).collect::<Vec<_>>());
    let Reply::Queue { status: all } = dispatch(&shared, request(90, Command::QueueStatus {
        queue_id:collection.clone(), after_number:0, limit:100,
    })) else { panic!("large page"); };
    all.validate().unwrap();
    assert_eq!(all.items.len(),35);
    assert!(!all.more);
    let mut original = Vec::new();
    loop {
        let Reply::QueueData{result:protocol::interfaces::queue::SubmissionResult::Bytes{ invocation_id, offset, total_bytes, bytes, handoff ,..}} = dispatch(&shared, request(90, Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueRead{
            queue_id:collection.clone(), invocation_id:all.items[34].invocation_id, offset:original.len(), max_bytes:31,
        }})) else { panic!("original bytes"); };
        assert_eq!(invocation_id,trace(35));
        assert_eq!(offset,original.len());
        assert!(!handoff);
        assert!(!bytes.is_empty());
        original.extend(bytes);
        if original.len() == total_bytes { break; }
    }
    let original: QueuedSubmission = serde_json::from_slice(&original).unwrap();
    assert_eq!(original.invocation.payload["input"]["prompt"],prompt);
}
