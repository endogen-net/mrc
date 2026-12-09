//! PTY test driver used by tests/integration/terminal/operator-terminal.py. No model or provider needed.
use mrc_cli::{config::Preferences,operator_terminal::{Attachment,TerminalUi},terminal::Console};
use std::{path::PathBuf,time::Duration};

#[tokio::main(flavor="current_thread")]
async fn main() {
    let dir=PathBuf::from(std::env::args_os().nth(1).unwrap());
    let prefs:Preferences=if dir.join("preferences.json").exists() {
        serde_json::from_slice(&std::fs::read(dir.join("preferences.json")).unwrap()).unwrap()
    } else {Preferences::default()};
    let mut console=Console::default();
    console.start().unwrap();
    assert!(console.interactive());
    let mut attachment=Attachment::open(&prefs).await.unwrap();
    std::fs::write(dir.join("new"),serde_json::to_vec(&attachment.binding).unwrap()).unwrap();
    std::fs::rename(dir.join("new"),dir.join("endpoint")).unwrap();
    let mut ui=TerminalUi::default();
    while !dir.join("stop").exists() {
        ui.tick(&attachment,&prefs,&mut console).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    ui.close(&mut console).await.unwrap();
    attachment.close().await;
}
