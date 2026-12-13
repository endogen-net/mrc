//! Submission collection operations, not the separate text-only Queue interface.
use mrc_queue::submissions::Store;
use mrc_discovery_protocol::TraceId;
use mrc_wire_host::{queue::QueuedSubmission, queue::{CollectionChange,ChangeRejection,DestinationPolicy as Policy,TransferSelection as Selection}};
use serde_json::json;
fn id(n:u8)->TraceId{format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()}
fn package(n:u8,queue:&str)->QueuedSubmission{
 serde_json::from_value(json!({"queue_id":queue,"text":format!("task {n}"),"mailbox":true,"origin_id":id(90),"invocation":{"endpoint":{"command":"/bin/false","args":["invoke"]},"cwd":"/tmp","payload":{"protocol":"mrc-component","version":1,"trace_id":id(n),"operation":"run","input":{"prompt":format!("task {n}"),"actor":{"kind":"model"}},"config":{"saved":"settings"}}}})).unwrap()
}
struct Fixture{path:std::path::PathBuf,store:Option<Store>,source:String,destination:String}
impl Fixture{
 fn new()->Self{let path=std::env::temp_dir().join(format!("mrc-collections-{}.sqlite",uuid::Uuid::new_v4()));let mut store=Store::open(&path).unwrap();let source=store.create_collection(Some("todo")).unwrap();let destination=store.create_queue().unwrap();Self{path,store:Some(store),source,destination}}
 fn s(&mut self)->&mut Store{self.store.as_mut().unwrap()}
 fn add(&mut self,n:u8,source:bool){let queue=if source{self.source.clone()}else{self.destination.clone()};self.s().append(id(n),&package(n,&queue)).unwrap();}
 fn transfer(&mut self,selection:Selection,policy:Policy)->CollectionChange{let (s,d)=(self.source.clone(),self.destination.clone());self.s().transfer(&s,&d,&selection,policy).unwrap()}
 fn clear(&mut self)->CollectionChange{let q=self.source.clone();self.s().clear_collection(&q).unwrap()}
}
impl Drop for Fixture{fn drop(&mut self){drop(self.store.take());std::fs::remove_file(&self.path).unwrap();std::fs::remove_file(self.path.with_extension("queue-lock")).unwrap();}}
fn rejected(change:CollectionChange,expected:ChangeRejection){assert!(matches!(change,CollectionChange::Rejected{reason} if reason==expected),"expected {expected:?}, got {change:?}");}
#[test]
fn metadata_names_revisions_and_empty_identity_survive_restart(){
 let mut f=Fixture::new();let ids=vec![f.source.clone(),f.destination.clone()];
 let cs=f.s().collections(&ids).unwrap();assert_eq!(cs[0].name.as_deref(),Some("todo"));assert!(cs[1].name.is_none());assert_eq!(cs[0].revision,0);
 let q=f.source.clone();assert!(f.s().rename_collection(&q,Some("later"),0).unwrap());assert!(!f.s().rename_collection(&q,Some("stale"),0).unwrap());
 for bad in ["","@todo","with space","a/b","-start"]{assert!(f.s().create_collection(Some(bad)).is_err());}
 drop(f.store.take());f.store=Some(Store::open(&f.path).unwrap());let c=f.s().collections(&ids).unwrap();assert_eq!(c[0].name.as_deref(),Some("later"));assert_eq!(c[0].revision,1);assert_eq!(c[0].live_count,0);
 assert!(f.s().rename_collection(&q,None,1).unwrap());assert!(f.s().collections(&ids).unwrap()[0].name.is_none());
}
#[test]
fn move_requires_empty_append_preserves_identity_settings_and_order_in_both_directions(){
 let mut f=Fixture::new();f.add(1,true);f.add(2,true);f.add(3,false);
 rejected(f.transfer(Selection::All,Policy::RequireEmpty),ChangeRejection::DestinationNotEmpty);
 let (s,d)=(f.source.clone(),f.destination.clone());assert_eq!(f.s().snapshot(&s).unwrap().count,2);assert_eq!(f.s().snapshot(&d).unwrap().count,1);
 let CollectionChange::Transferred{items,..}=f.transfer(Selection::Items{item_ids:vec![id(2),id(1)]},Policy::Append)else{panic!()};
 assert_eq!(items.iter().map(|i|(i.item_id,i.source_number,i.destination_number)).collect::<Vec<_>>(),vec![(id(1),1,2),(id(2),2,3)]);
 assert!(f.s().snapshot(&s).unwrap().items.is_empty());let snapshot=f.s().snapshot(&d).unwrap();assert_eq!(snapshot.items.iter().map(|i|i.invocation_id).collect::<Vec<_>>(),vec![id(3),id(1),id(2)]);
 assert!(f.s().read(&s,id(1),0,65536).unwrap().is_none());let bytes=f.s().read(&d,id(1),0,65536).unwrap().unwrap();
 let moved:QueuedSubmission=serde_json::from_slice(&bytes.1).unwrap();let mut expected=package(1,&s);expected.queue_id=d.clone();assert_eq!(serde_json::to_value(moved).unwrap(),serde_json::to_value(expected).unwrap());
 let CollectionChange::Transferred{items,..}=f.s().transfer(&d,&s,&Selection::All,Policy::RequireEmpty).unwrap()else{panic!()};assert_eq!(items.len(),3);assert_eq!(f.s().snapshot(&s).unwrap().count,3);
}
#[test]
fn blocked_or_missing_selection_is_all_or_nothing_and_clear_retains_collection(){
 let mut f=Fixture::new();f.add(1,true);f.add(2,true);let s=f.source.clone();
 assert!(f.s().reserve(&s,id(80),&[id(2)]).unwrap());
 rejected(f.transfer(Selection::All,Policy::Append),ChangeRejection::ItemsBlocked);rejected(f.clear(),ChangeRejection::ItemsBlocked);
 assert_eq!(f.s().snapshot(&s).unwrap().count,2);
 rejected(f.transfer(Selection::Items{item_ids:vec![id(1),id(99)]},Policy::Append),ChangeRejection::ItemsNotFound);
 assert!(matches!(f.transfer(Selection::Items{item_ids:vec![id(1)]},Policy::Append),CollectionChange::Transferred{..}));
 // Even a soft-deleted reserved item must not lose the outstanding reservation in clear.
 f.add(3,true);assert!(f.s().delete(&s,2,false).unwrap());rejected(f.clear(),ChangeRejection::ItemsBlocked);
 assert!(f.s().release_reserved(&s,id(80)).unwrap());
 assert!(matches!(f.clear(),CollectionChange::Cleared{removed_count:1,..}));
 assert!(f.s().snapshot(&s).unwrap().items.is_empty());assert!(!f.s().delete(&s,2,true).unwrap());
 let metadata=f.s().collections(&[s]).unwrap();assert_eq!(metadata[0].name.as_deref(),Some("todo"));
}
#[test]
fn running_interrupted_and_unknown_are_not_moved_or_cleared(){
 let mut f=Fixture::new();f.add(1,true);f.add(2,true);let (s,d)=(f.source.clone(),f.destination.clone());
 f.s().take(&s).unwrap();rejected(f.transfer(Selection::All,Policy::Append),ChangeRejection::ItemsBlocked);rejected(f.clear(),ChangeRejection::ItemsBlocked);
 f.s().interrupted(id(1)).unwrap();drop(f.store.take());f.store=Some(Store::open(&f.path).unwrap());let snapshot=f.s().snapshot(&s).unwrap();assert_eq!(snapshot.items[0].state,"stop_requested");assert_eq!(snapshot.unresolved,vec![id(1)]);
 rejected(f.transfer(Selection::All,Policy::Append),ChangeRejection::ItemsBlocked);rejected(f.clear(),ChangeRejection::ItemsBlocked);
 rejected(f.s().transfer(&s,&s,&Selection::All,Policy::Append).unwrap(),ChangeRejection::SameCollection);
 let unknown=uuid::Uuid::new_v4().to_string();assert_eq!(f.s().transfer(&s,&unknown,&Selection::All,Policy::Append).unwrap_err().kind(),std::io::ErrorKind::NotFound);assert!(f.s().clear_collection(&unknown).is_err());assert_eq!(f.s().snapshot(&d).unwrap().count,0);
}
#[test]
fn complete_clear_removes_work_and_tombstones_but_not_metadata(){
 let mut f=Fixture::new();f.add(1,true);f.add(2,true);let s=f.source.clone();
 assert!(matches!(f.clear(),CollectionChange::Cleared{removed_count:2,..}));let status=f.s().snapshot(&s).unwrap();assert!(status.items.is_empty());assert!(!f.s().delete(&s,1,true).unwrap());
 drop(f.store.take());f.store=Some(Store::open(&f.path).unwrap());assert_eq!(f.s().collections(&[s]).unwrap()[0].name.as_deref(),Some("todo"));
}
