//! Alternate-screen lifetime and drawing, without component policy.
use std::io::{self, Write};
use crossterm::{cursor, execute, terminal::{self, ClearType}};
#[derive(Debug)]
pub enum Error { Input(io::Error), Output(io::Error), Both{input:io::Error,output:io::Error}, Cleanup{primary:Box<Error>,cleanup:Box<Error>} }
pub struct Terminal { active: bool }
impl Terminal {
    pub fn new() -> Result<Self, Error> {
        let mut terminal=Self{active:false};match terminal.resume(){Ok(())=>Ok(terminal),Err(primary)=>match terminal.pause(){Ok(())=>Err(primary),Err(cleanup)=>Err(Error::Cleanup{primary:Box::new(primary),cleanup:Box::new(cleanup)})}}
    }
    pub fn resume(&mut self) -> Result<(), Error> {
        terminal::enable_raw_mode().map_err(Error::Input)?;
        if !self.active {
            self.active = true;
            execute!(io::stdout(), terminal::EnterAlternateScreen)
                .map_err(Error::Output)?;
        }
        execute!(io::stdout(), cursor::Hide)
            .map_err(Error::Output)
    }
    // Give actions cooked input and a clean screen without exposing shell history.
    pub fn handoff(&mut self) -> Result<(), Error> {
        terminal::disable_raw_mode().map_err(Error::Input)?;
        execute!(io::stdout(), cursor::Show, cursor::MoveTo(0, 0), terminal::Clear(ClearType::All))
            .map_err(Error::Output)
    }
    pub fn pause(&mut self) -> Result<(), Error> {
        if !self.active { return Ok(()); }
        // Restore input even when output delivery has failed.
        let input = terminal::disable_raw_mode();
        let output = execute!(io::stdout(), cursor::Show, terminal::LeaveAlternateScreen);
        self.active = false;
        match (input,output){(Ok(()),Ok(()))=>Ok(()),(Err(input),Err(output))=>Err(Error::Both{input,output}),(Err(error),_)=>Err(Error::Input(error)),(_,Err(error))=>Err(Error::Output(error))}
    }
    pub fn draw(&self, screen: &super::layout::Screen) -> Result<(), Error> {
        let mut out = io::stdout().lock();
        execute!(out, cursor::Hide, cursor::MoveTo(0, 0), terminal::Clear(ClearType::All))
            .map_err(Error::Output)?;
        let (width, height) = terminal::size().map_err(Error::Output)?;
        // Reserve the final column/row to avoid terminal autowrap scrolling the screen.
        let text = screen.lines(usize::from(width.saturating_sub(1)), usize::from(height.saturating_sub(1))).join("\r\n");
        write!(out, "\x1b[0m{text}\x1b[0m")
            .and_then(|_| out.flush()).map_err(Error::Output)
    }
    pub fn draw_field(&self, heading: &super::layout::Screen, value: &str) -> Result<(), Error> {
        let (width, height) = terminal::size().map_err(Error::Output)?;
        let width = usize::from(width.saturating_sub(1));
        let available = usize::from(height.saturating_sub(2));
        let mut lines = heading.lines(width, available);
        let (field, column) = super::layout::field(value, width);
        let row = lines.len() as u16;
        lines.push(field);
        let mut out = io::stdout().lock();
        execute!(out, cursor::Hide, cursor::MoveTo(0, 0), terminal::Clear(ClearType::All))
            .map_err(Error::Output)?;
        write!(out, "\x1b[0m{}\x1b[0m", lines.join("\r\n")).map_err(Error::Output)?;
        execute!(out, cursor::MoveTo(column, row), cursor::Show).map_err(Error::Output)?;
        out.flush().map_err(Error::Output)
    }

}
impl Drop for Terminal { fn drop(&mut self) { let _ = self.pause(); } }

