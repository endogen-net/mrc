//! Serialized transcript output and interactive input. Only this owner writes
//! while raw mode is active; dropping it removes the prompt and restores termios.
use crate::failure::Failure;
use crossterm::{
    event::{
        DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind, KeyModifiers,
    },
    terminal,
};
use std::io::{self, IsTerminal, Write};
use terminal_ui::{editor::{Editor, Projection}, scrollback::Prompt};

pub use crate::input::safe;
fn write(text: &str) -> Result<(), Failure> {
    let mut out = io::stdout().lock();
    out.write_all(text.as_bytes())
        .and_then(|_| out.flush())
        .map_err(|error| Failure::new("output_delivery_failed", false).native(error))
}


#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum InputMode {
    #[default]
    Insert,
    Command,
    Reasoning,
}

/// Shared diagnostic label width: grow to fit, shrink only beyond three spare cells.
#[derive(Default)]
struct DiagnosticLabelWidth(usize);
impl DiagnosticLabelWidth {
    fn observe(&mut self, label: &str) -> usize {
        let width = unicode_width::UnicodeWidthStr::width(label);
        if width > self.0 || self.0.saturating_sub(width) > 3 {
            self.0 = width;
        }
        self.0
    }
}

// Legacy terminals report auto-repeat as Press, with no release event. Keep a
// sliding quiet boundary only on visit return; never drain/discard other input.
const DETACH_QUIET: std::time::Duration = std::time::Duration::from_millis(500);
#[derive(Default)]
struct ReturnDetachGuard {
    quiet_since: Option<std::time::Instant>,
}
impl ReturnDetachGuard {
    fn suppress(&mut self, event: &Event, detach: bool, now: std::time::Instant) -> bool {
        match event {
            Event::Key(key) if detach => {
                if key.kind == KeyEventKind::Release {
                    self.quiet_since = None;
                    return false;
                }
                // A reported repeat is never a new detach gesture, even outside
                // the return guard or after a long scheduling delay.
                if key.kind == KeyEventKind::Repeat {
                    if self.quiet_since.is_some() { self.quiet_since = Some(now); }
                    return true;
                }
                if let Some(since) = self.quiet_since {
                    if now.duration_since(since) < DETACH_QUIET {
                        self.quiet_since = Some(now);
                        return true;
                    }
                    self.quiet_since = None;
                }
            }
            Event::Key(key) if key.kind == KeyEventKind::Press
                && !matches!(key.code, KeyCode::Modifier(_)) => self.quiet_since = None,
            Event::Paste(_) => self.quiet_since = None,
            _ => {}
        }
        false
    }
}

#[derive(Default)]
pub struct Console {
    presentation: presentation::Options,
    prompt: Option<Prompt>,
    prompt_label: Option<String>,
    editor: Editor,
    vocabulary: crate::completion::Vocabulary,
    raw: bool,
    bindings: crate::config::Bindings,
    history: crate::history::History,
    history_path: Option<std::path::PathBuf>,
    history_loaded: bool,
    history_browse: crate::history::Browse,
    input_mode: InputMode,
    one_shot_goal_key: Option<(KeyCode,KeyModifiers)>,
    input_started: bool,
    return_detach: ReturnDetachGuard,
    deferred: Option<presentation::content::Content>,
    deferred_bytes: usize,
    diagnostic_labels: DiagnosticLabelWidth,
    diagnostic_component: Option<String>,
}

#[derive(Debug)]
pub enum PickerError {
    Message(String),
    Terminal(Failure),
}

pub enum Input {
    Pending,
    Line(String),
    Command(String),
    /// Resolve the selected Goal in the session, then invoke its Wizard capability.
    Detach,
}

impl Console {
    fn command_mode(&self) -> bool {
        self.input_mode != InputMode::Insert
    }

    // Display the pending command without putting it in the editable draft.
    fn input_projection(&self) -> Projection {
        if self.input_mode == InputMode::Reasoning {
            let text = "Enter reasoning level 0–7 (Esc to cancel): ".to_owned();
            Projection { cursor: text.len(), text }
        } else {
            self.editor.projection()
        }
    }

    pub fn configure_presentation(&mut self, mut options: presentation::Options) {
        options.context = presentation::model::Context { origin: presentation::model::Origin::Assistant, purpose: presentation::model::Purpose::Answer };
        self.presentation = options;
    }

    pub fn set_vocabulary(&mut self, words: Vec<String>) {
        self.vocabulary = crate::completion::Vocabulary::with_personal(words);
    }

    pub fn set_alias_names(&mut self,names:Vec<String>) {self.vocabulary.aliases=names;}
    pub fn set_component_commands(&mut self, commands: std::collections::BTreeMap<String, Vec<String>>) {
        self.vocabulary.set_commands(commands);
    }

    fn prepare_prompt(&mut self) {
        if let Some(prompt) = &mut self.prompt {
            prompt.set_marker_style(self.presentation.theme.resolve(self.presentation.context, presentation::model::Role::Prompt, true));
            let input_style = if std::env::var_os("NO_COLOR").is_none() {
                self.presentation.theme.resolve(presentation::model::Context {
                    origin: presentation::model::Origin::User, purpose: presentation::model::Purpose::Input
                }, presentation::model::Role::Body, true)
            } else { Default::default() };
            prompt.set_input_style(input_style);
            prompt.set_command_mode(self.input_mode != InputMode::Insert);
            let preview = if self.input_mode != InputMode::Insert {
                ""
            } else {
                self.vocabulary.preview(&self.editor)
            };
            let mut style = presentation::style::Style::default();
            if std::env::var_os("NO_COLOR").is_none() {
                style = self.presentation.theme.resolve(self.presentation.context, presentation::model::Role::Completion, true);
            } else {
                style.attributes.set(presentation::style::Attribute::Reverse);
            }
            prompt.set_preview(preview, style);
        }
    }

    pub fn goal_commands(&mut self,goal:&mrc_wire_session::goal::Goal,announce:bool)->Result<(),Failure>{
        for warning in self.bindings.select_goal(goal){self.print(&format!("{}\n",crate::input::safe(&warning)))?;}
        if announce && !goal.commands.is_empty(){
            self.print(&format!("{} Goal shell command(s). Type /cmd list.\n",goal.commands.len()))?;
        }
        Ok(())
    }
    pub fn goal_policies(&mut self, policies: Result<Vec<mrc_wire_session::submit::PolicyReference>, String>) -> Result<(), Failure> {
        let label = match policies {
            Ok(pins) if pins.is_empty() => "Policies: none".into(),
            Ok(pins) => format!("Policies: {}", pins.iter().map(|pin| {
                format!("{} (rev {})", crate::input::safe(&pin.document_id), pin.revision)
            }).collect::<Vec<_>>().join(", ")),
            Err(message) => format!("Policies unavailable: {}", crate::input::safe(&message)),
        };
        self.print(&format!("{label}\n"))
    }
    pub fn set_bindings(&mut self, bindings: crate::config::Bindings) { self.bindings = bindings; }
    pub fn select_history(&mut self, path: Option<std::path::PathBuf>, goal: &str) {
        use sha2::{Digest, Sha256};
        self.history_path = path.map(|directory|directory.join(format!("{:x}.jsonl", Sha256::digest(goal.as_bytes()))));
        self.history = Default::default();
        self.history_browse.reset();
        self.history_loaded = false;
        self.vocabulary.clear_usage();
    }

    /// Configure before the first input is read or recorded.
    pub fn set_history_path(&mut self, path: Option<std::path::PathBuf>) {
        self.history_path = path;
    }

    /// Query on each command so statistics follow terminal resizes. Redirected
    /// output uses a stable width, not an unrelated controlling terminal.
    pub fn columns(&self) -> usize {
        if io::stdout().is_terminal() {
            terminal::size()
                .map(|(columns, _)| usize::from(columns))
                .unwrap_or(80)
        } else {
            80
        }
    }

    pub fn interactive(&self) -> bool {
        self.prompt.is_some()
    }
    /// Do not emit terminal control bytes to pipes, redirected output, or TERM=dumb.
    pub fn set_prompt_label(&mut self, label: Option<&str>) -> Result<(), Failure> {
        if label.is_some_and(|s| s.is_empty() || s.chars().any(char::is_control)) {
            return Err(Failure::new("input_invalid", false));
        }
        self.prompt_label = label.map(str::to_owned);
        Ok(())
    }

    pub fn start(&mut self) -> Result<(), Failure> {
        if !io::stdin().is_terminal()
            || !io::stdout().is_terminal()
            || std::env::var("TERM").is_ok_and(|term| term == "dumb")
        {
            return Ok(());
        }
        self.load_history()?;
        terminal::enable_raw_mode().map_err(|error| Failure::new("session_failed", false).native(error).context("phase","enable_raw_mode"))?;
        self.raw = true;
        if let Err(error)=crossterm::execute!(io::stdout(), EnableBracketedPaste, crossterm::event::PushKeyboardEnhancementFlags(crossterm::event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)) {
            let mut primary=Failure::new("output_delivery_failed", false).native(error).context("phase","enable_bracketed_paste");
            if let Err(cleanup)=self.finish(){primary=primary.caused_by(cleanup);}return Err(primary);
        }
        let mut prompt = Prompt::new(terminal::size().unwrap_or((80, 24)));
        if let Some(label) = &self.prompt_label {
            prompt.set_label(label);
            prompt.color_label(std::env::var_os("NO_COLOR").is_none()
                && std::env::var("TERM").as_deref() != Ok("dumb"));
        }
        self.prompt = Some(prompt);
        if !self.input_started {
            self.input_started = true;
            if std::env::var(crate::foreground::RETURN_INPUT_GUARD).ok()
                .and_then(|value| value.parse::<u32>().ok()) == Some(std::process::id()) {
                self.return_detach.quiet_since = Some(std::time::Instant::now());
            }
        }
        match self.redraw(){Ok(())=>Ok(()),Err(mut error)=>{if let Err(cleanup)=self.finish(){error=error.caused_by(cleanup);}Err(error)}}
    }
    pub fn print(&mut self, text: &str) -> Result<(), Failure> {
        self.print_styled(&presentation::content::Content::text(&safe(text), self.presentation.theme.resolve(presentation::model::Context { origin: presentation::model::Origin::System, purpose: presentation::model::Purpose::Notice }, presentation::model::Role::Body, true)))
    }
    /// Local submission echo, not an engine acceptance or conversation event.
    pub fn print_submission(&mut self, text: &str) -> Result<(), Failure> {
        let text = safe(text);
        use presentation::{content::Content, model::{Context, Origin, Purpose, Role}};
        let context = Context { origin: Origin::User, purpose: Purpose::Input };
        let body = self.presentation.theme.resolve(context, Role::Body, true);
        // The entire local echo uses the editor text style, not the mode's
        // independently coloured prompt marker or received-message style.
        let marker = body;
        let mut echo = Content::default();
        for line in text.split('\n') {
            echo.extend(&Content::text(self.prompt_label.as_deref().unwrap_or(">"), marker));
            echo.extend(&Content::text(&format!(" {line}\n"), body));
        }
        self.print_styled(&echo)
    }
    pub fn print_message(&mut self, origin: presentation::model::Origin, text: &str) -> Result<(), Failure> {
        let mut formatter = presentation::format::Formatter::new(
            presentation::model::Context { origin, purpose: presentation::model::Purpose::Message },
            self.presentation.format.clone(), self.presentation.theme.clone());
        let mut content = presentation::content::Content::default();
        formatter.push(&mut content, presentation::model::Element::Text { text, role: presentation::model::Role::Body });
        self.print_styled(&content)
    }
    /// Native presentation insert: metadata and literal body remain separate.
    pub fn print_unsupported_command(&mut self, text: &str) -> Result<(), Failure> {
        self.print_styled(&crate::commands::unsupported(text, &self.presentation.theme))
    }
    /// Only call after a successful attachment; failed or cancelled picks retain mode.
    pub fn goal_switched(&mut self, name: &str) -> Result<(), Failure> {
        self.load_history()?;
        self.input_mode = InputMode::Insert;
        self.print_entry(presentation::model::Origin::System,
            presentation::model::Purpose::Success, "[goal]",
            &format!("Switched to goal: {name}"))
    }
    pub fn print_progress(&mut self, component: &str, fields: &crate::progress::Fields) -> Result<(), Failure> {
        self.print_diagnostic(component, fields, presentation::model::Purpose::Status)
    }
    pub fn print_confirmation(&mut self, component: &str, fields: &crate::progress::Fields) -> Result<(), Failure> {
        self.print_diagnostic(component, fields, presentation::model::Purpose::Confirmation)
    }
    pub fn print_diagnostic(&mut self, component: &str, fields: &crate::progress::Fields,
        purpose: presentation::model::Purpose) -> Result<(), Failure> {
        let content = self.diagnostic_content(component, fields, purpose);
        self.print_styled(&content)?;
        self.diagnostic_component = Some(component.to_owned());
        Ok(())
    }
    fn diagnostic_content(&mut self, component: &str, fields: &crate::progress::Fields,
        purpose: presentation::model::Purpose) -> presentation::content::Content {
        use presentation::{content::Content, model::{Context, Origin, Role}};
        let columns = self.columns().saturating_sub(1).max(1);
        let label = diagnostic_heading(component, columns);
        let visible_label = if self.diagnostic_component.as_deref() == Some(component) { "" } else { &label };
        let context = Context { origin: Origin::System, purpose };
        presentation::labelled::stacked(
            &Content::text(visible_label, self.presentation.theme.resolve(context, Role::Label, true)),
            &fields.content_for(purpose, &self.presentation), columns,
            self.presentation.theme.resolve(context, Role::Separator, true))
    }
    pub fn print_sizes(&mut self, component: &str, sizes: &crate::progress::Sizes) -> Result<(), Failure> {
        let label = crate::progress::component_label(component);
        let label_columns = self.diagnostic_labels.observe(&label);
        self.print_styled(&sizes.render(&label, &self.presentation,
            label_columns, self.columns().saturating_sub(1)))?;
        Ok(())
    }
    pub fn print_entry(&mut self, origin: presentation::model::Origin,
        purpose: presentation::model::Purpose, label: &str, body: &str) -> Result<(), Failure> {
        use presentation::{content::Content, model::{Context, Role}};
        let context = Context { origin, purpose };
        let mut content = Content::text(&format!("{label}\n"),
            self.presentation.theme.resolve(context, Role::Label, true));
        if !body.is_empty() {
            content.extend(&Content::text(&format!("{body}\n"),
                self.presentation.theme.resolve(context, Role::Body, true)));
        }
        self.print_styled(&content)
    }
    pub fn print_styled(&mut self, content: &presentation::content::Content) -> Result<(), Failure> {
        if content.is_empty() { return Ok(()); }
        // Only visible intervening content breaks a consecutive diagnostic group.
        self.diagnostic_component = None;
        if let Some(deferred)=&mut self.deferred {
            let bytes=content.byte_len();
            // A temporary terminal handoff is not a transcript store. Bound it
            // and fail explicitly rather than block the live Broker reader.
            if self.deferred_bytes.saturating_add(bytes)>8*1024*1024 {
                return Err(Failure::new("output_limit",false));
            }
            deferred.extend(content);self.deferred_bytes+=bytes;return Ok(());
        }
        self.display_styled(content)
    }
    fn display_styled(&mut self, content: &presentation::content::Content) -> Result<(), Failure> {
        let unstyled;
        let content = if std::env::var_os("NO_COLOR").is_some() {
            unstyled = presentation::content::Content::text(&content.plain(), Default::default()); &unstyled
        } else { content };
        self.prepare_prompt();
        let projection = self.input_projection();
        if let Some(prompt) = &mut self.prompt {
            write(&prompt.update_styled(content, &projection, terminal::size().unwrap_or((80,24))))
        } else if io::stdout().is_terminal() && !std::env::var("TERM").is_ok_and(|t| t == "dumb") && std::env::var_os("NO_COLOR").is_none() {
            write(&terminal_ui::styled::encode(content, "\n"))
        } else {
            write(&content.plain())
        }
    }
    fn load_history(&mut self) -> Result<(), Failure> {
        if self.history_loaded { return Ok(()); }
        self.history_loaded = true;
        if let Some(path) = self.history_path.clone() {
            match crate::history::History::load(path.clone()) {
                Ok(history) => {
                    for prompt in history.inputs() {
                        self.vocabulary.observe_prompt(prompt);
                    }
                    self.history = history;
                },
                Err(error) => self.print(&format!("History unavailable ({}): {error}\n", path.display()))?,
            }
        }
        Ok(())
    }
    /// Record submitted input before dispatch, regardless of the command/backend outcome.
    pub fn remember_input(&mut self, text: &str) -> Result<(), Failure> {
        self.load_history()?;
        self.vocabulary.observe_prompt(text);
        if let Err(error) = self.history.record(text) {
            self.print(&format!("Could not save input history: {error}\n"))?;
        }
        Ok(())
    }
    fn redraw(&mut self) -> Result<(), Failure> {
        self.prepare_prompt();
        let projection = self.input_projection();
        if let Some(prompt) = &mut self.prompt {
            write(&prompt.update(
                "",
                &projection,
                terminal::size().unwrap_or((80, 24)),
            ))?;
        }
        Ok(())
    }
    /// Terminal handoff only. The session must keep draining its live viewer;
    /// transcript writes are deferred until ownership returns. Editor state is
    /// not replaced. No input reader may run concurrently with the picker.
    pub fn suspend_for_picker(&mut self) -> Result<(), PickerError> {
        if !self.interactive() { return Err(PickerError::Message("The goal picker requires an interactive terminal; use /live cli goal_select with an explicit Goal selector.".into())); }
        self.suspend_for_child().map_err(PickerError::Terminal)
    }
    /// Release terminal ownership to a foreground child while deferring transcript writes.
    pub fn suspend_for_child(&mut self) -> Result<(), Failure> {
        self.finish()?;
        self.deferred=Some(Default::default());self.deferred_bytes=0;
        Ok(())
    }
    pub fn resume_after_picker(&mut self) -> Result<(), Failure> {
        self.resume_after_child()
    }
    pub fn resume_after_child(&mut self) -> Result<(), Failure> {
        self.resume_with_notice("")
    }
    pub fn has_deferred_output(&self)->bool{self.deferred_bytes>0}
    pub fn resume_with_notice(&mut self,notice:&str)->Result<(),Failure>{
        let pending=self.deferred.take().unwrap_or_default();self.deferred_bytes=0;
        self.start()?;
        if !notice.is_empty(){self.print(notice)?;}
        self.print_styled(&pending)
    }
    pub fn restore_input(&mut self, text: &str) -> Result<(), Failure> {
        if self.interactive() {
            self.editor = Editor::default();
            self.editor.insert(text, mrc_wire_session::submit::MAX_PROMPT);
            self.history_browse.reset();
            self.input_mode = InputMode::Insert;
            self.redraw()?;
        }
        Ok(())
    }

    pub fn edit(&mut self,action:mrc_wire_session::cli::EditAction,max_bytes:usize)->Result<(),Failure>{
        use mrc_wire_session::cli::EditAction::*;
        match action {
            Left=>self.editor.left(),Right=>self.editor.right(),Home=>self.editor.home(),End=>self.editor.end(),
            Backspace=>self.editor.backspace(),Delete=>self.editor.delete(),Clear=>self.editor=Editor::default(),
            Reset=>{self.editor=Editor::default();self.history_browse.reset();self.input_mode=InputMode::Insert;},
            Complete=>{self.vocabulary.complete(&mut self.editor,max_bytes);}
        }
        self.redraw()
    }
    pub fn editor_action(&mut self,action:&str,max_bytes:usize)->Result<bool,Failure>{
        if let Some(name)=action.strip_prefix("edit ") {
            if let Ok(op)=serde_json::from_value(serde_json::json!(name)){self.edit(op,max_bytes)?;return Ok(true);}
            return Ok(false);
        }
        match action {
            "command_mode"=>self.input_mode=InputMode::Command,
            "insert_mode"=>self.input_mode=InputMode::Insert,
            "reasoning_mode"=>self.input_mode=InputMode::Reasoning,
            "history_previous"|"history_next"=>{
                self.history_browse.move_by(action=="history_previous",&self.history,&mut self.editor,max_bytes);
            }
            _=>return Ok(false)
        }
        self.redraw()?;Ok(true)
    }
    pub fn event(&mut self, event: Event, max_bytes: usize) -> Result<Input, Failure> {
        let detach = match &event {
            Event::Key(key) if self.input_mode == InputMode::Reasoning =>
                key.code == KeyCode::Char('d') && key.modifiers.contains(KeyModifiers::CONTROL),
            Event::Key(key) => self.bindings.lookup(*key, self.command_mode()) == Some(Some("/cli detach")),
            _ => false,
        };
        if self.return_detach.suppress(&event, detach, std::time::Instant::now()) {
            return Ok(Input::Pending);
        }
        if let Event::Key(key)=&event {
            if key.kind==KeyEventKind::Repeat && self.one_shot_goal_key==Some((key.code,key.modifiers)) {
                return Ok(Input::Pending);
            }
            if key.kind!=KeyEventKind::Repeat {self.one_shot_goal_key=None;}
        }
        let mut rejected = false;
        match event {
            Event::Resize(..) => {}
            Event::Paste(_) if self.command_mode() => return Ok(Input::Pending),
            Event::Paste(text) => {
                let text = text.replace("\r\n", "\n").replace('\r', "\n");
                rejected = !self.editor.paste(&safe(&text), max_bytes);
            }
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if self.input_mode==InputMode::Reasoning && key.modifiers.contains(KeyModifiers::CONTROL) {
                    match key.code {
                        KeyCode::Char('c') => {
                            self.editor = Editor::default();
                            self.history_browse.reset();
                            self.input_mode = InputMode::Insert;
                            self.redraw()?;
                            return Ok(Input::Pending);
                        }
                        KeyCode::Char('d') => return Ok(Input::Detach),
                        _ => {}
                    }
                }
                if self.input_mode == InputMode::Reasoning {
                    // The pending choice owns keyboard input until selected or
                    // cancelled; bindings and paste cannot submit another action.
                    let command = match (key.code, key.modifiers) {
                        (KeyCode::Char(level @ '0'..='7'), KeyModifiers::NONE)
                            if key.kind == KeyEventKind::Press => {
                            self.input_mode = InputMode::Insert;
                            Some(format!("/cli future_reasoning_set {}",["none","minimal","low","medium","high","xhigh","max","ultra"][(level as u8-b'0') as usize]))
                        }
                        (KeyCode::Esc, _) | (KeyCode::Char('g'), KeyModifiers::CONTROL) => {
                            self.input_mode = InputMode::Command;
                            None
                        }
                        _ => None,
                    };
                    self.redraw()?;
                    return Ok(command.map_or(Input::Pending, Input::Command));
                }
                if let Some(binding)=self.bindings.lookup(key,self.command_mode()) {
                    let Some(cmd)=binding.map(str::to_owned) else{return Ok(Input::Pending)};
                    if let Some(action)=cmd.strip_prefix("/cli ") {
                        if action.starts_with("goal_command ") && key.kind!=KeyEventKind::Press{return Ok(Input::Pending);}
                        if action.starts_with("goal_command ") && self.command_mode() && self.bindings.command_mode_goal(key) {
                            // Leave command mode before dispatch: even a stale binding or
                            // launch failure must return to the preserved prompt draft.
                            self.input_mode=InputMode::Insert;
                            self.one_shot_goal_key=Some((key.code,key.modifiers));
                            self.redraw()?;
                        }
                        if action=="detach" {return Ok(Input::Detach);}
                        if action=="reasoning_mode" && key.kind!=KeyEventKind::Press {return Ok(Input::Pending);}
                        if self.editor_action(action,max_bytes)? {return Ok(Input::Pending);}
                    }
                    return Ok(Input::Command(cmd));
                }
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    _ if self.command_mode() && key.code != KeyCode::Enter
                        && !(ctrl && matches!(key.code, KeyCode::Char('c' | 'd'))) => return Ok(Input::Pending),
                    KeyCode::Enter => {
                        let text = self.editor.expanded();
                        self.prepare_prompt();
                        if let Some(prompt) = &mut self.prompt {
                            write(&prompt.finish())?;
                        }
                        self.editor = Editor::default();
                        self.input_mode = InputMode::Insert;
                        self.history_browse.reset();
                        self.redraw()?;
                        return Ok(Input::Line(text));
                    }
                    KeyCode::Char(c)
                        if !ctrl
                            && !key.modifiers.contains(KeyModifiers::ALT)
                            && !c.is_control() =>
                    {
                        rejected = !self.editor.insert(&c.to_string(), max_bytes);
                    }
                    _ => return Ok(Input::Pending),
                }
            }
            _ => return Ok(Input::Pending),
        }
        if rejected {
            write("\x07")?;
        }
        self.redraw()?;
        Ok(Input::Pending)
    }
    pub fn finish(&mut self) -> Result<(), Failure> {
        let mut result = if let Some(mut prompt) = self.prompt.take() {
            write(&prompt.finish_at(terminal::size().unwrap_or((80, 24))))
        } else {
            Ok(())
        };
        if self.raw {
            // Always restore input settings, including when writing output failed.
            for failure in [crossterm::execute!(io::stdout(), crossterm::event::PopKeyboardEnhancementFlags, DisableBracketedPaste).err().map(|error|Failure::new("output_delivery_failed",false).native(error).context("phase","disable_bracketed_paste")),terminal::disable_raw_mode().err().map(|error|Failure::new("session_failed",false).native(error).context("phase","restore_terminal"))].into_iter().flatten(){result=match result{Ok(())=>Err(failure),Err(primary)=>Err(primary.caused_by(failure))};}
            self.raw = false;
        }
        result
    }
}
impl Drop for Console {
    fn drop(&mut self) {
        if let Err(error)=self.finish(){error.observation();}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;
    fn detach_event(kind: KeyEventKind) -> Event {
        Event::Key(KeyEvent::new_with_kind(KeyCode::Char('d'), KeyModifiers::CONTROL, kind))
    }

    #[test]
    fn return_detach_guard_slides_through_long_legacy_repeat_and_allows_fresh_press() {
        let start = std::time::Instant::now();
        let mut guard = ReturnDetachGuard { quiet_since: Some(start) };
        for ms in (0..3000).step_by(30) {
            assert!(guard.suppress(&detach_event(KeyEventKind::Press), true,
                start + std::time::Duration::from_millis(ms)));
            // Focus and resize events must not re-arm detach.
            for event in [Event::Resize(80, 24), Event::FocusGained, Event::FocusLost] {
                assert!(!guard.suppress(&event, false,
                    start + std::time::Duration::from_millis(ms)));
            }
        }
        assert!(!guard.suppress(&detach_event(KeyEventKind::Press), true,
            start + std::time::Duration::from_millis(3470)));
        assert!(guard.quiet_since.is_none());
    }

    #[test]
    fn return_detach_guard_accepts_release_or_other_intent_without_eating_input() {
        let start = std::time::Instant::now();
        for event in [detach_event(KeyEventKind::Release),
            Event::Key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)),
            Event::Paste("kept text".into())] {
            let mut guard = ReturnDetachGuard { quiet_since: Some(start) };
            assert!(!guard.suppress(&event, matches!(&event, Event::Key(key) if key.kind == KeyEventKind::Release), start));
            assert!(guard.quiet_since.is_none());
            assert!(!guard.suppress(&detach_event(KeyEventKind::Press), true, start));
        }
    }

    #[test]
    fn explicit_detach_repeat_never_detaches_and_normal_launch_press_is_unchanged() {
        for mode in [InputMode::Insert, InputMode::Command, InputMode::Reasoning] {
            let mut console = Console::default();
            console.input_mode = mode;
            assert!(matches!(console.event(detach_event(KeyEventKind::Repeat), 1024).unwrap(), Input::Pending));
            assert!(matches!(console.event(detach_event(KeyEventKind::Release), 1024).unwrap(), Input::Pending));
            assert!(matches!(console.event(detach_event(KeyEventKind::Press), 1024).unwrap(), Input::Detach));
        }
    }

    #[test]
    fn returned_console_preserves_text_and_accepts_subsequent_detach_in_all_modes() {
        for mode in [InputMode::Insert, InputMode::Command, InputMode::Reasoning] {
            let mut console = Console::default();
            console.input_mode = mode;
            console.return_detach.quiet_since = Some(std::time::Instant::now());
            console.editor.insert("draft", 1024);
            assert!(matches!(console.event(detach_event(KeyEventKind::Press), 1024).unwrap(), Input::Pending));
            assert_eq!(console.editor.expanded(), "draft");
            console.event(detach_event(KeyEventKind::Release), 1024).unwrap();
            assert!(matches!(console.event(detach_event(KeyEventKind::Press), 1024).unwrap(), Input::Detach));
        }
        let mut console = Console::default();
        console.return_detach.quiet_since = Some(std::time::Instant::now());
        console.event(Event::Paste("kept text".into()), 1024).unwrap();
        assert_eq!(console.editor.expanded(), "kept text");
        assert!(matches!(console.event(detach_event(KeyEventKind::Press), 1024).unwrap(), Input::Detach));
    }

    #[test]
    fn goal_recall_isolated_on_switch_and_reopen() {
        let tmp=tempfile::tempdir().unwrap();
        let base=tmp.path().join("prompts");
        let legacy=tmp.path().join("legacy-prompts");
        std::fs::write(&legacy, "{\"prompt\":\"unscoped legacy\"}\n").unwrap();
        let mut console=Console::default();
        for (goal,prompt) in [("/one","first"),("/two","second")] {
            console.select_history(Some(base.clone()),goal);
            console.remember_input(prompt).unwrap();
            assert_eq!(console.history.inputs().collect::<Vec<_>>(),[prompt]);
        }
        console.select_history(Some(base.clone()),"/one");
        console.load_history().unwrap();
        assert_eq!(console.history.inputs().collect::<Vec<_>>(),["first"]);
        assert!(std::fs::read_to_string(legacy).unwrap().contains("legacy"));
    }

    #[test]
    fn configured_history_path_is_used_for_read_and_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history/prompts.jsonl");
        let mut history = crate::history::History::load(path.clone()).unwrap();
        history.record("previous prompt").unwrap();
        let mut console = Console::default();
        console.set_history_path(Some(path.clone()));
        console.remember_input("new prompt").unwrap();
        assert_eq!(console.history.inputs().collect::<Vec<_>>(), ["previous prompt", "new prompt"]);
        assert_eq!(crate::history::History::load(path).unwrap().inputs().collect::<Vec<_>>(),
            ["previous prompt", "new prompt"]);
    }
    fn press(console: &mut Console, code: KeyCode) -> Input {
        console.event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)), 100).unwrap()
    }

    fn shortcut_goal()->mrc_wire_session::goal::Goal {
        serde_json::from_value(serde_json::json!({
            "id":"g","revision":1,"name":"/g","instructions":"","locations":[],
            "scope_id":"s","runtime_ref":"r","commands":[
                {"name":"zip","purpose":"Package sources","command":"echo zip","key":"esc+1"},
                {"name":"status","purpose":"Show status","command":"echo status","key":"ctrl+1"}
            ]
        })).unwrap()
    }

    #[test]
    fn esc_goal_shortcut_is_one_shot_and_preserves_draft_and_cursor() {
        let mut console=Console::default();
        assert!(console.bindings.select_goal(&shortcut_goal()).is_empty());
        console.editor.insert("draft 界\nsecond",100);
        console.editor.left();
        let draft=console.editor.clone();
        assert!(matches!(press(&mut console,KeyCode::Esc),Input::Pending));
        assert!(console.input_mode==InputMode::Command);
        let Input::Command(command)=press(&mut console,KeyCode::Char('1')) else{panic!("expected shortcut");};
        let request:serde_json::Value=serde_json::from_str(command.strip_prefix("/cli goal_command ").unwrap()).unwrap();
        assert_eq!(request["goal_id"],"g");
        assert_eq!(request["key"],"esc+1");
        assert!(request.get("name").is_none());
        assert!(console.input_mode==InputMode::Insert);
        assert_eq!(console.editor,draft);
        // Even a later dispatch rejection (removed binding, busy job, etc.)
        // cannot leave command mode active: it has already been exited.
        assert!(crate::config::bound_goal_command(&[],request["key"].as_str().unwrap()).is_err());
        press(&mut console,KeyCode::Char('!'));
        let mut edited=draft;
        edited.insert("!",100);
        assert_eq!(console.editor,edited);
    }

    #[test]
    fn esc_goal_shortcut_does_not_capture_prompt_text_or_ctrl_binding() {
        let mut console=Console::default();
        console.bindings.select_goal(&shortcut_goal());
        assert!(matches!(press(&mut console,KeyCode::Char('1')),Input::Pending));
        assert_eq!(console.editor.expanded(),"1");
        for mode in [InputMode::Insert,InputMode::Command] {
            console.input_mode=mode;
            let Input::Command(command)=console.event(Event::Key(KeyEvent::new(
                KeyCode::Char('1'),KeyModifiers::CONTROL,
            )),100).unwrap() else{panic!("expected Ctrl shortcut");};
            let request:serde_json::Value=serde_json::from_str(command.strip_prefix("/cli goal_command ").unwrap()).unwrap();
            assert_eq!(request["key"],"ctrl+1");
            assert!(console.input_mode==mode);
            assert_eq!(console.editor.expanded(),"1");
        }
    }

    #[test]
    fn esc_goal_shortcut_ignores_paste_repeat_and_release() {
        let mut console=Console::default();
        console.bindings.select_goal(&shortcut_goal());
        press(&mut console,KeyCode::Esc);
        for event in [
            Event::Paste("1".into()),
            Event::Key(KeyEvent::new_with_kind(KeyCode::Char('1'),KeyModifiers::NONE,KeyEventKind::Repeat)),
            Event::Key(KeyEvent::new_with_kind(KeyCode::Char('1'),KeyModifiers::NONE,KeyEventKind::Release)),
        ] {
            assert!(matches!(console.event(event,100).unwrap(),Input::Pending));
            assert!(console.input_mode==InputMode::Command);
            assert_eq!(console.editor.expanded(),"");
        }
        assert!(matches!(press(&mut console,KeyCode::Char('1')),Input::Command(_)));
        for kind in [KeyEventKind::Repeat,KeyEventKind::Release] {
            assert!(matches!(console.event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char('1'),KeyModifiers::NONE,kind,
            )),100).unwrap(),Input::Pending));
            assert!(console.input_mode==InputMode::Insert);
            assert_eq!(console.editor.expanded(),"");
        }
        press(&mut console,KeyCode::Char('1'));
        assert_eq!(console.editor.expanded(),"1");
    }

    #[test]
    fn submission_echo_is_literal_and_preserves_lines() {
        for (input, expected) in [
            ("/last exec", "> /last exec\n"),
            ("**hello**", "> **hello**\n"),
            ("first\nsecond", "> first\n> second\n"),
            ("", "> \n"),
        ] {
            let mut console = Console::default();
            console.deferred = Some(Default::default());
            console.print_submission(input).unwrap();
            assert_eq!(console.deferred.as_ref().unwrap().plain(), expected);
        }
    }

    #[test]
    fn received_user_entry_colors_label_and_full_literal_body_not_local_echo() {
        use presentation::{model::{Context, Origin, Purpose, Role}, style::Attribute};
        for options in [presentation::Options::default(), presentation_config::tokyo_nights(),
            presentation_config::tokyo_nights_bright(), presentation_config::silver_ash(),
            presentation_config::cherry_blossom(), presentation_config::witch_hazel()]
        {
            let input = Context { origin: Origin::User, purpose: Purpose::Input };
            let received = Context { origin: Origin::User, purpose: Purpose::Message };
            let input_style = options.theme.resolve(input, Role::Body, true);
            let received_style = options.theme.resolve(received, Role::Body, true);
            assert_eq!(received_style.foreground_color,
                Some(presentation::style::Color::Rgb { r: 0x7d, g: 0xcf, b: 0xff }));
            assert_ne!(input_style.foreground_color, received_style.foreground_color);
            let mut console = Console::default();
            console.configure_presentation(options);
            // Named Witch/Wizard prompts must not colour the local echo with
            // their decorative marker style instead of the typing style.
            console.prompt_label = Some("mode>".into());
            console.deferred = Some(Default::default());
            let body = "**literal** 界\n`code`\n# heading";
            console.print_submission(body).unwrap();
            let echo = console.deferred.take().unwrap();
            for span in echo.lines.iter().flatten() {
                assert_eq!(span.style.foreground_color, input_style.foreground_color);
            }
            console.deferred = Some(Default::default());
            console.print_entry(Origin::User, Purpose::Message, "[user]", body).unwrap();
            let entry = console.deferred.take().unwrap();
            assert_eq!(entry.plain(), format!("[user]\n{body}\n"));
            for (line, spans) in entry.lines.iter().enumerate() {
                for span in spans {
                    assert_eq!(span.style.foreground_color, received_style.foreground_color);
                    assert_eq!(span.style.background_color, None);
                    assert_eq!(span.style.attributes.has(Attribute::Bold), line == 0);
                }
            }
        }
    }

    #[test]
    fn reasoning_choice_dispatches_each_level_without_enter_and_preserves_draft() {
        for level in '0'..='7' {
            let mut console = Console::default();
            console.editor.insert("draft 界", 100);
            console.editor.left();
            let draft = console.editor.clone();
            press(&mut console, KeyCode::Esc);
            assert!(matches!(press(&mut console, KeyCode::Char('r')), Input::Pending));
            assert!(console.input_projection().text.contains("0–7"));
            assert!(matches!(press(&mut console, KeyCode::Char(level)), Input::Command(command) if command == format!("/cli future_reasoning_set {}",["none","minimal","low","medium","high","xhigh","max","ultra"][(level as u8-b'0') as usize])));
            assert!(console.input_mode == InputMode::Insert);
            assert_eq!(console.editor, draft);
            assert_eq!(console.input_projection(), draft.projection());
            assert!(matches!(press(&mut console, KeyCode::Char('!')), Input::Pending));
            let mut edited = draft;
            edited.insert("!", 100);
            assert_eq!(console.editor, edited);
        }
    }

    #[test]
    fn ctrl_c_clears_prompt_and_ctrl_d_detaches_in_every_mode() {
        for mode in [InputMode::Insert, InputMode::Command, InputMode::Reasoning] {
            for draft in ["", "draft 界\nsecond line"] {
                let mut console = Console::default();
                console.editor.insert(draft, 100);
                console.input_mode = mode;
                assert!(matches!(console.event(Event::Key(KeyEvent::new(
                    KeyCode::Char('d'), KeyModifiers::CONTROL,
                )), 100).unwrap(), Input::Detach));
                assert_eq!(console.editor.expanded(), draft);
                assert!(matches!(console.event(Event::Key(KeyEvent::new(
                    KeyCode::Char('c'), KeyModifiers::CONTROL,
                )), 100).unwrap(), Input::Pending));
                assert_eq!(console.editor.expanded(), "");
                assert!(console.input_mode == InputMode::Insert);
            }
        }
    }

    #[test]
    fn reasoning_choice_cancels_without_submission_or_draft_changes() {
        for key in [
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
        ] {
            let mut console = Console::default();
            console.editor.insert("draft", 100);
            console.editor.left();
            let draft = console.editor.clone();
            press(&mut console, KeyCode::Esc);
            press(&mut console, KeyCode::Char('r'));
            assert!(matches!(console.event(Event::Key(key), 100).unwrap(), Input::Pending));
            assert!(console.input_mode == InputMode::Command);
            assert_eq!(console.editor, draft);
            press(&mut console, KeyCode::Char('i'));
            assert!(console.input_mode == InputMode::Insert);
        }
    }

    #[test]
    fn reasoning_choice_ignores_invalid_keys_paste_and_release() {
        let mut console = Console::default();
        press(&mut console, KeyCode::Esc);
        press(&mut console, KeyCode::Char('r'));
        for event in [
            Event::Paste("4".into()),
            Event::Resize(20, 5),
            Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Event::Key(KeyEvent::new(KeyCode::Char('8'), KeyModifiers::NONE)),
            Event::Key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE)),
            Event::Key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::ALT)),
            Event::Key(KeyEvent::new_with_kind(KeyCode::Char('4'), KeyModifiers::NONE, KeyEventKind::Release)),
            Event::Key(KeyEvent::new_with_kind(KeyCode::Char('4'), KeyModifiers::NONE, KeyEventKind::Repeat)),
        ] {
            assert!(matches!(console.event(event, 100).unwrap(), Input::Pending));
            assert!(console.input_mode == InputMode::Reasoning);
            assert_eq!(console.editor.expanded(), "");
        }
        assert!(matches!(press(&mut console, KeyCode::Char('4')), Input::Command(_)));
    }

    #[test]
    fn reasoning_shortcut_does_not_capture_insert_mode_text() {
        let mut console = Console::default();
        press(&mut console, KeyCode::Char('r'));
        press(&mut console, KeyCode::Char('4'));
        assert_eq!(console.editor.expanded(), "r4");
        assert!(console.input_mode == InputMode::Insert);
    }

    #[test]
    fn picker_defers_styled_output_and_has_an_explicit_memory_bound() {
        let mut console=Console::default();console.deferred=Some(Default::default());
        console.print("deferred\n").unwrap();
        assert_eq!(console.deferred.as_ref().unwrap().plain(),"deferred\n");
        console.deferred_bytes=8*1024*1024;
        assert_eq!(console.print("one byte too many").unwrap_err().code.as_str(),"output_limit");
        assert_eq!(console.deferred.as_ref().unwrap().plain(),"deferred\n");
    }
    #[test]
    fn successful_switch_enters_insert_mode_and_uses_success_theme() {
        use presentation::model::{Context, Origin, Purpose, Role};
        let mut console = Console::default();
        console.deferred = Some(Default::default());
        console.input_mode = InputMode::Command;
        console.editor.insert("draft", 100);
        console.editor.left();
        let draft = console.editor.clone();
        console.goal_switched("target").unwrap();
        assert!(!console.command_mode());
        assert_eq!(console.editor, draft);
        let content = console.deferred.as_ref().unwrap();
        assert_eq!(content.plain(), "[goal]\nSwitched to goal: target\n");
        let context = Context { origin: Origin::System, purpose: Purpose::Success };
        assert_eq!(content.lines[0][0].style,
            console.presentation.theme.resolve(context, Role::Label, true));
        assert_eq!(content.lines[1][0].style,
            console.presentation.theme.resolve(context, Role::Body, true));
        console.goal_policies(Ok(vec![mrc_wire_session::submit::PolicyReference {
            document_id: "programming".into(), revision: 3,
        }])).unwrap();
        assert!(console.deferred.as_ref().unwrap().plain().ends_with("Policies: programming (rev 3)\n"));
        console.event(Event::Key(KeyEvent::new(KeyCode::Char('!'), KeyModifiers::NONE)), 100).unwrap();
        assert_eq!(console.editor.expanded(), "draf!t");
    }
    #[test]
    fn ctrl_w_requests_wizard_without_changing_editor_in_both_modes() {
        for command_mode in [false, true] {
            let mut console = Console::default();
            console.editor.insert("draft", 100);
            console.editor.left();
            if command_mode {
                console.event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)), 100).unwrap();
            }
            let draft = console.editor.clone();
            assert!(matches!(console.event(Event::Key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL)), 100).unwrap(), Input::Command(cmd) if cmd=="/cli spawn wizard"));
            assert_eq!(console.editor, draft);
            assert_eq!(console.command_mode(), command_mode);
        }
    }
    #[test]
    fn insert_mode_ctrl_g_requests_picker_without_changing_editor() {
        let mut console = Console::default();
        console.editor.insert("draft", 100);
        console.editor.left();
        let draft = console.editor.clone();
        assert!(matches!(
            console.event(Event::Key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL)), 100).unwrap(),
            Input::Command(command) if command == "/cli goal_choose"
        ));
        assert_eq!(console.editor, draft);
        assert!(!console.command_mode());
    }
    #[test]
    fn command_mode_ctrl_g_requests_picker_without_changing_editor() {
        let mut console=Console::default();
        console.editor.insert("draft",100);console.editor.left();
        let draft=console.editor.clone();
        console.event(Event::Key(KeyEvent::new(KeyCode::Esc,KeyModifiers::NONE)),100).unwrap();
        assert!(matches!(console.event(Event::Key(KeyEvent::new(KeyCode::Char('g'),KeyModifiers::CONTROL)),100).unwrap(),Input::Command(command) if command=="/cli goal_choose"));
        assert_eq!(console.editor,draft);assert!(console.command_mode());
        console.event(Event::Key(KeyEvent::new(KeyCode::Char('i'),KeyModifiers::NONE)),100).unwrap();
        console.event(Event::Key(KeyEvent::new(KeyCode::Char('g'),KeyModifiers::NONE)),100).unwrap();
        assert_eq!(console.editor.expanded(),"drafgt");assert!(!console.command_mode());
    }
    #[test]
    fn command_mode_ctrl_space_requests_previous_goal_without_changing_editor() {
        // NUL is decoded by crossterm as Ctrl+Space; enhanced protocols may
        // express the same key as Ctrl+@. Neither is a plain space.
        for code in [KeyCode::Char(' '), KeyCode::Char('@')] {
            let mut console=Console::default();
            console.editor.insert("draft",100);console.editor.left();
            let draft=console.editor.clone();
            console.event(Event::Key(KeyEvent::new(KeyCode::Esc,KeyModifiers::NONE)),100).unwrap();
            for _ in 0..2 {
                assert!(matches!(console.event(Event::Key(KeyEvent::new(code,KeyModifiers::CONTROL)),100).unwrap(),Input::Command(command) if command=="/cli goal_previous"));
                assert_eq!(console.editor,draft);assert!(console.command_mode());
            }
            for code in [KeyCode::Char('g'),KeyCode::Char('G')] {
                assert!(matches!(console.event(Event::Key(KeyEvent::new(code,KeyModifiers::NONE)),100).unwrap(),Input::Pending));
                assert_eq!(console.editor,draft);
            }
            console.event(Event::Key(KeyEvent::new(KeyCode::Char('i'),KeyModifiers::NONE)),100).unwrap();
            assert!(matches!(console.event(Event::Key(KeyEvent::new(code,KeyModifiers::CONTROL)),100).unwrap(),Input::Pending));
            assert_eq!(console.editor,draft);
        }
    }
    #[test]
    fn submitted_commands_and_prompts_share_recall_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.jsonl");
        let mut console = Console::default();
        console.history_loaded = true;
        console.history = crate::history::History::load(path.clone()).unwrap();
        for input in ["a prompt", "/live cli measurement context", "  /unknown args", "/steer more detail", "  "] {
            console.remember_input(input).unwrap();
        }
        let saved = crate::history::History::load(path).unwrap();
        assert_eq!(saved.inputs().collect::<Vec<_>>(), ["a prompt", "/live cli measurement context", "  /unknown args", "/steer more detail"]);
        console.editor.insert("draft", 100);
        console.event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)), 100).unwrap();
        for expected in ["/steer more detail", "  /unknown args", "/live cli measurement context", "a prompt"] {
            console.event(Event::Key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE)), 100).unwrap();
            assert_eq!(console.editor.expanded(), expected);
        }
    }
    #[test]
    fn command_mode_history_and_editing() {
        let mut console = Console::default();
        console.history.record("first").unwrap();
        console.history.record("second").unwrap();
        console.editor.insert("draft", 100); console.editor.left();
        let draft = console.editor.clone();
        {
            let mut key = |code| console.event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)), 100).unwrap();
            key(KeyCode::Esc); key(KeyCode::Char('k'));
            assert!(matches!(key(KeyCode::Char('x')), Input::Pending));
            key(KeyCode::Char('k')); key(KeyCode::Char('j')); key(KeyCode::Char('j'));
        }
        assert_eq!(console.editor, draft);
        console.event(Event::Key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE)), 100).unwrap();
        console.event(Event::Key(KeyEvent::new(KeyCode::Char('!'), KeyModifiers::NONE)), 100).unwrap();
        assert_eq!(console.editor.expanded(), "draf!t");
        assert!(!console.command_mode());
    }
    #[test]
    fn command_mode_enter_submits_recalled_prompt() {
        let mut console = Console::default(); console.history.record("old prompt").unwrap();
        for code in [KeyCode::Esc, KeyCode::Char('k')] {
            console.event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)), 100).unwrap();
        }
        let input = console.event(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)), 100).unwrap();
        assert!(matches!(input, Input::Line(text) if text == "old prompt"));
        assert!(!console.command_mode());
        assert_eq!(console.editor.expanded(), "");
    }
    #[test]
    fn replaced_commands_feed_completion_without_reviving_removed_names() {
        let global=tempfile::tempdir().unwrap();let local=tempfile::tempdir().unwrap();
        std::fs::write(local.path().join("commands.yaml"),"mode: replace\n/peek: {builtin: /last}\n").unwrap();
        let aliases=crate::aliases::Aliases::load_layers(global.path(),local.path()).unwrap();
        let mut console=Console::default();
        console.set_alias_names(aliases.names().map(str::to_owned).collect());
        console.editor.insert("/la",100);
        console.event(Event::Key(KeyEvent::new(KeyCode::Tab,KeyModifiers::NONE)),100).unwrap();
        assert_eq!(console.editor.expanded(),"/la");
        console.editor=Editor::default();console.editor.insert("/pe",100);
        console.event(Event::Key(KeyEvent::new(KeyCode::Tab,KeyModifiers::NONE)),100).unwrap();
        assert_eq!(console.editor.expanded(),"/peek");
    }

    #[test]
    fn layered_keys_feed_terminal_events_without_reviving_removed_defaults() {
        let global=tempfile::tempdir().unwrap();let local=tempfile::tempdir().unwrap();
        std::fs::write(global.path().join("keybindings.yaml"),"mode: replace\ncommand: {f2: /lower}\n").unwrap();
        std::fs::write(local.path().join("keybindings.yaml"),"all_modes: {f2: /cli goal_choose}\n").unwrap();
        let mut console=Console::default();
        console.set_bindings(crate::config::bindings_layers(global.path(),local.path()).unwrap());
        console.editor.insert("draft",100);
        assert!(matches!(console.event(Event::Key(KeyEvent::new(KeyCode::F(2),KeyModifiers::NONE)),100).unwrap(),Input::Command(cmd) if cmd=="/cli goal_choose"));
        assert!(matches!(console.event(Event::Key(KeyEvent::new(KeyCode::Char('g'),KeyModifiers::CONTROL)),100).unwrap(),Input::Pending));
        assert_eq!(console.editor.expanded(),"draft");
    }

    #[test]
    fn configured_command_preserves_draft_and_cursor() {
        let mut console=Console::default();
        console.set_bindings(serde_yaml::from_str("f2: /live cli measurement context").unwrap());
        console.editor.insert("draft",1024);
        console.editor.left();
        let before=console.editor.projection();
        assert!(matches!(console.event(Event::Key(KeyEvent::new(KeyCode::F(2),KeyModifiers::NONE)),1024).unwrap(),Input::Command(command) if command=="/live cli measurement context"));
        let after=console.editor.projection();
        assert_eq!(before.text,after.text);
        assert_eq!(before.cursor,after.cursor);
    }
    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }
    #[test]
    fn removed_pager_has_no_completion_and_ctrl_g_requests_goal_picker() {
        let mut console = Console::default();
        console.editor.insert("/pa", 1024);
        console.event(key(KeyCode::Tab), 1024).unwrap();
        assert_eq!(console.editor.expanded(), "/pa");
        assert!(matches!(
            console.event(Event::Key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL)), 1024).unwrap(),
            Input::Command(command) if command == "/cli goal_choose"
        ));
        assert_eq!(console.editor.expanded(), "/pa");
    }

    #[test]
    fn plain_tab_completes_but_modified_tab_and_release_leave_draft_unchanged() {
        let mut c = Console::default();
        assert!(c.editor.insert("/li", 100));
        let before = c.editor.clone();
        for modifiers in [
            KeyModifiers::SHIFT,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL,
        ] {
            c.event(Event::Key(KeyEvent::new(KeyCode::Tab, modifiers)), 100)
                .unwrap();
            assert_eq!(c.editor, before);
        }
        let mut release = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
        release.kind = KeyEventKind::Release;
        c.event(Event::Key(release), 100).unwrap();
        assert_eq!(c.editor, before);
        c.event(key(KeyCode::Tab), 100).unwrap();
        assert_eq!(c.editor.expanded(), "/live");
        assert_eq!(c.editor.cursor(), 5);
        let Input::Line(line) = c.event(key(KeyCode::Enter), 100).unwrap() else {
            panic!("expected submission")
        };
        assert_eq!(line, "/live");
    }
    #[test]
    fn editing_preserves_cursor_and_paste_is_atomic() {
        let mut c = Console::default();
        for ch in "ac".chars() {
            c.event(key(KeyCode::Char(ch)), 100).unwrap();
        }
        c.event(key(KeyCode::Left), 100).unwrap();
        c.event(key(KeyCode::Char('b')), 100).unwrap();
        c.event(Event::Paste("one\r\ntwo".into()), 100).unwrap();
        assert_eq!(c.editor.expanded(), "abone\ntwoc");
        c.event(key(KeyCode::Backspace), 100).unwrap();
        assert_eq!(c.editor.expanded(), "abc");
        assert_eq!(c.editor.projection().cursor, 2);
        c.event(key(KeyCode::Delete), 100).unwrap();
        assert_eq!(c.editor.expanded(), "ab");
    }
    #[test]
    fn controls_cannot_inject_terminal_sequences() {
        assert_eq!(safe("\x1b[2J\r\x07\n"), "\\u{1b}[2J\\r\\u{7}\n");
    }
}

#[cfg(test)]
mod diagnostic_label_tests {
    use super::DiagnosticLabelWidth;

    #[test]
    fn consecutive_diagnostics_share_label_and_other_content_breaks_group() {
        let mut console = super::Console::default();
        console.deferred = Some(Default::default());
        let fields = crate::progress::Fields::from("stdout: actual command output");
        console.print_progress("mrc-tool-exec", &fields).unwrap();
        // The transcript closes text before each diagnostic; an empty close
        // must not interrupt the group.
        console.print_styled(&Default::default()).unwrap();
        console.print_progress("mrc-tool-exec", &fields).unwrap();
        let multiline = crate::progress::Fields::from("stderr: one\ntwo");
        console.print_progress("mrc-tool-exec", &multiline).unwrap();
        let text = console.deferred.as_ref().unwrap().plain();
        assert_eq!(text.matches("[tool-exec]").count(), 1);
        assert!(text.starts_with("[tool-exec]\n│ stdout: actual command output\n│ stdout:"));
        assert_eq!(text.matches("actual command output").count(), 2);
        assert!(text.contains("two"));
        assert!(!text.contains("\n\n"));
        console.print_progress("mrc-turn", &fields).unwrap();
        console.print_progress("mrc-tool-exec", &fields).unwrap();
        assert_eq!(console.deferred.as_ref().unwrap().plain().matches("[tool-exec]").count(), 2);
        console.print_styled(&presentation::content::Content::text("intervening model text\n", Default::default())).unwrap();
        console.print_progress("mrc-tool-exec", &fields).unwrap();
        assert_eq!(console.deferred.as_ref().unwrap().plain().matches("[tool-exec]").count(), 3);
    }

    #[test]
    fn shorter_labels_retain_width_within_three_cells() {
        let mut labels = DiagnosticLabelWidth::default();
        assert_eq!(labels.observe("[context]"), 9);
        assert_eq!(labels.observe("[submit]"), 9); // One cell shorter.
        assert_eq!(labels.observe("[12345]"), 9); // Two cells shorter.
        for _ in 0..10 {
            assert_eq!(labels.observe("[turn]"), 9); // Three cells shorter; no expiry.
        }
        assert_eq!(labels.observe("[run]"), 5); // Four cells shorter: shrink now.
        assert_eq!(labels.observe("[run]"), 5);
    }

    #[test]
    fn longer_labels_always_fit_and_become_the_new_basis() {
        let mut labels = DiagnosticLabelWidth::default();
        assert_eq!(labels.observe("[run]"), 5);
        assert_eq!(labels.observe("[turn]"), 6);
        assert_eq!(labels.observe("[context]"), 9);
        assert_eq!(labels.observe("[very-long-label]"), 17);
        assert_eq!(labels.observe("[context]"), 9);
    }

    #[test]
    fn rendered_column_shrinks_without_rewriting_old_content() {
        use presentation::model::Purpose;
        let mut labels = DiagnosticLabelWidth::default();
        let fields = crate::progress::Fields::from("abcdefghijklmnop");
        let options = presentation::Options::default();
        let mut render = |label: &str| {
            let width = labels.observe(label);
            fields.render_for(label, Purpose::Status, &options, width, 24).plain()
        };
        let old = render("[context]");
        assert_eq!(old, "[context] abcdefghijklmn\n          op\n");
        for _ in 0..6 {
            assert_eq!(render("[turn]"), "[turn]    abcdefghijklmn\n          op\n");
        }
        assert_eq!(render("[run]"), "[run] abcdefghijklmnop\n");
        assert_eq!(old, "[context] abcdefghijklmn\n          op\n");
    }

    #[test]
    fn threshold_uses_display_cells_and_width_is_per_console() {
        let mut labels = DiagnosticLabelWidth::default();
        assert_eq!(labels.observe("[context]"), 9);
        assert_eq!(labels.observe("[界界]"), 9); // Six cells: retain at the threshold.
        assert_eq!(labels.observe("[界a]"), 5); // Five cells: shrink beyond it.
        assert_eq!(labels.observe("[e\u{301}]"), 5);
        assert_eq!(DiagnosticLabelWidth::default().observe("[e\u{301}]"), 3);
    }
}

// Limit a heading to terminal cells without splitting a Unicode grapheme.
fn diagnostic_heading(component: &str, columns: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;
    let label = safe(&crate::progress::component_label(component));
    if UnicodeWidthStr::width(label.as_str()) <= columns { return label; }
    let mut heading = String::new();
    let mut width = 0;
    for grapheme in label.graphemes(true) {
        let next = UnicodeWidthStr::width(grapheme);
        if width + next > columns.saturating_sub(1) { break; }
        heading.push_str(grapheme);
        width += next;
    }
    heading.push('…');
    heading
}

#[cfg(test)]
mod diagnostic_heading_tests {
    #[test]
    fn command_heading_fits_cells_and_preserves_graphemes() {
        let label = super::diagnostic_heading("mrc-tool-exec · printf 界界界界界界", 24);
        assert!(label.starts_with("[tool-exec · "));
        assert!(label.ends_with('…'));
        assert!(unicode_width::UnicodeWidthStr::width(label.as_str()) <= 24);
    }
}
