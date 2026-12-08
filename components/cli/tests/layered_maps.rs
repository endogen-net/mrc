use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use mrc_cli::{aliases::Aliases, config, ui_commands::Context};
use std::{fs, path::Path};

fn context() -> Context<'static> {
    Context { cli:mrc_cli::client::trace(), run:None, goal:"goal", session:Some("session"), queue:None }
}
fn put(dir:&Path,name:&str,text:&str) { fs::write(dir.join(name),text).unwrap(); }
fn f(n:u8)->KeyEvent {KeyEvent::new(KeyCode::F(n),KeyModifiers::NONE)}

#[test]
fn all_merge_replace_combinations_have_identical_scope_precedence() {
    for global_mode in ["merge","replace"] {
        for local_mode in ["merge","replace"] {
            let global=tempfile::tempdir().unwrap();let local=tempfile::tempdir().unwrap();
            put(global.path(),"commands.yaml",&format!("mode: {global_mode}\n/global: {{builtin: /last}}\n/same: {{call: /cli detach}}\n"));
            put(local.path(),"commands.yaml",&format!("mode: {local_mode}\n/local: {{builtin: /goal}}\n/same: {{call: /cli goal_choose}}\n"));
            let aliases=Aliases::load_layers(global.path(),local.path()).unwrap();
            let names=aliases.names().collect::<Vec<_>>();
            assert!(names.contains(&"/local"));
            assert_eq!(names.contains(&"/global"),local_mode=="merge");
            assert_eq!(names.contains(&"/cancel"),global_mode=="merge" && local_mode=="merge");
            assert_eq!(aliases.expand("/same",context()).unwrap(),"/cli goal_choose {}");
            put(global.path(),"keybindings.yaml",&format!("mode: {global_mode}\nf2: /global\nf3: /same\n"));
            put(local.path(),"keybindings.yaml",&format!("mode: {local_mode}\nf4: /local\nf3: /local\n"));
            let keys=config::bindings_layers(global.path(),local.path()).unwrap();
            assert_eq!(keys.command(f(4)),Some("/local"));
            assert_eq!(keys.command(f(3)),Some("/local"));
            assert_eq!(keys.command(f(2)),if local_mode=="merge"{Some("/global")}else{None});
            assert_eq!(keys.command(KeyEvent::new(KeyCode::Char('g'),KeyModifiers::CONTROL)).is_some(),global_mode=="merge" && local_mode=="merge");
        }
    }
}

#[test]
fn absent_empty_replace_null_and_removed_builtins_reach_the_effective_dispatch() {
    let global=tempfile::tempdir().unwrap();let local=tempfile::tempdir().unwrap();
    assert!(Aliases::load_layers(global.path(),local.path()).unwrap().names().any(|n|n=="/last"));
    put(global.path(),"commands.yaml","{}\n");
    put(local.path(),"commands.yaml","mode: replace\n");
    let aliases=Aliases::load_layers(global.path(),local.path()).unwrap();
    assert_eq!(aliases.names().count(),0);
    for name in ["/goal","/last","/quota","/status"] {
        assert!(aliases.expand(name,context()).is_err(),"removed builtin {name} bypassed map");
        assert!(aliases.description(name).is_none());
    }
    for name in ["/cli goal_choose {}","/bin goal goal_list {}","/live","/help"] {
        assert_eq!(aliases.expand(name,context()).unwrap(),name);
    }
    put(local.path(),"commands.yaml","mode: replace\n/peek: {builtin: /last}\n/last: null\n");
    let aliases=Aliases::load_layers(global.path(),local.path()).unwrap();
    assert!(aliases.expand("/last",context()).is_err());
    let expanded=aliases.expand("/peek",context()).unwrap();
    assert!(matches!(mrc_cli::ui_commands::parse(&expanded,context()),Some(Ok(_))));
    assert_eq!(aliases.names().collect::<Vec<_>>(),["/peek"]);
    put(local.path(),"keybindings.yaml","mode: replace\n");
    assert_eq!(config::bindings_layers(global.path(),local.path()).unwrap().lookup(f(2),false),None);
    put(local.path(),"keybindings.yaml","f2: null\n");
    assert_eq!(config::bindings_layers(global.path(),local.path()).unwrap().lookup(f(2),false),Some(None));
}

#[test]
fn higher_all_modes_overrides_lower_specific_but_local_specific_wins() {
    let global=tempfile::tempdir().unwrap();let local=tempfile::tempdir().unwrap();
    put(global.path(),"keybindings.yaml","command: {f2: /global}\ninsert: {f2: /other}\n");
    put(local.path(),"keybindings.yaml","all_modes: {f2: /local, f3: /all}\ninsert: {f3: /insert}\ncommand: {f3: null}\n");
    let keys=config::bindings_layers(global.path(),local.path()).unwrap();
    assert_eq!(keys.lookup(f(2),true),Some(Some("/local")));
    assert_eq!(keys.lookup(f(2),false),Some(Some("/local")));
    assert_eq!(keys.lookup(f(3),false),Some(Some("/insert")));
    assert_eq!(keys.lookup(f(3),true),Some(None));
}

#[test]
fn malformed_lower_layers_reserved_names_and_normalized_collisions_fail_with_path() {
    let global=tempfile::tempdir().unwrap();let local=tempfile::tempdir().unwrap();
    for (name,bad) in [("commands.yaml","/cli: null\n"),("commands.yaml","mode: invalid\n"),
        ("commands.yaml","/x: {call: /x}\n"),("keybindings.yaml","ctrl+i: /one\ntab: /two\n"),
        ("keybindings.yaml","mode: invalid\n"),("keybindings.yaml","f2: 13\n")] {
        put(global.path(),name,bad);put(local.path(),name,"mode: replace\n");
        let error=if name=="commands.yaml" {Aliases::load_layers(global.path(),local.path()).err().unwrap().to_string()}
            else{config::bindings_layers(global.path(),local.path()).unwrap_err().to_string()};
        assert!(error.contains(global.path().join(name).to_str().unwrap()),"{error}");
        fs::remove_file(global.path().join(name)).unwrap();fs::remove_file(local.path().join(name)).unwrap();
    }
}

#[test]
fn symlinked_shared_files_are_read_once_and_dangling_files_are_errors() {
    use std::os::unix::fs::symlink;
    let root=tempfile::tempdir().unwrap();let global=root.path().join("global");let local=root.path().join("local");
    fs::create_dir(&global).unwrap();symlink(&global,&local).unwrap();
    put(&global,"commands.yaml","mode: replace\n/only: {builtin: /last}\n");
    assert_eq!(Aliases::load_layers(&global,&local).unwrap().names().collect::<Vec<_>>(),["/only"]);
    fs::remove_file(global.join("commands.yaml")).unwrap();symlink("missing",global.join("commands.yaml")).unwrap();
    assert!(Aliases::load_layers(&global,&local).err().unwrap().to_string().contains("commands.yaml"));
    symlink("missing",global.join("keybindings.yaml")).unwrap();
    assert!(config::bindings_layers(&global,&local).unwrap_err().to_string().contains("keybindings.yaml"));
}

#[test]
fn effective_keymap_rejects_typos_and_unbinds_disabled_aliases() {
    let global=tempfile::tempdir().unwrap();let local=tempfile::tempdir().unwrap();
    let aliases=Aliases::load_layers(global.path(),local.path()).unwrap();
    let mut keys=config::bindings_layers(global.path(),local.path()).unwrap();
    keys.reconcile_commands(&aliases).unwrap();
    assert_eq!(keys.lookup(f(6),false), Some(Some("/env")));
    for typo in ["/environmnt","/cli goal_chose","/cli edit ennd"] {
        put(local.path(),"keybindings.yaml",&format!("f2: {typo}\n"));
        let mut keys=config::bindings_layers(global.path(),local.path()).unwrap();
        assert!(keys.reconcile_commands(&aliases).is_err(),"accepted {typo}");
    }
    put(local.path(),"keybindings.yaml","{}\n");
    put(local.path(),"commands.yaml","/env: null\n");
    let aliases=Aliases::load_layers(global.path(),local.path()).unwrap();
    let mut keys=config::bindings_layers(global.path(),local.path()).unwrap();
    keys.reconcile_commands(&aliases).unwrap();
    assert_eq!(keys.lookup(f(6),false),Some(None));
    assert_eq!(keys.lookup(f(6),true), Some(None));
    put(local.path(),"commands.yaml","/test: {call: /cli goal_chose}\n");
    assert!(Aliases::load_layers(global.path(),local.path()).is_err());
}
