use std::io::{self, Write as _};

use crossterm::{cursor::MoveTo, execute};
use ratatui::{Terminal, backend::CrosstermBackend};

use crate::clipboard;
use crate::state::{AppState, HyperlinkOverlay};
use crate::ui;

// A shrink followed by a grow can leave the backend at its original size while
// tmux has already discarded cells. Autoresize alone cannot detect that damage.
pub(super) fn requires_full_redraw(event: &crossterm::event::Event) -> bool {
    matches!(event, crossterm::event::Event::Resize(_, _))
}

pub(super) fn render_frame(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    state: &mut AppState,
) -> io::Result<()> {
    terminal.draw(|frame| ui::draw(frame, state))?;

    // Write OSC 8 hyperlink overlays after frame render.
    write_hyperlink_overlays(terminal.backend_mut(), &state.layout.hyperlink_overlays)?;

    // Flush any pending OSC 52 clipboard payload (set by notices copy).
    // On I/O failure, restore the payload and propagate the error so the
    // user's copy request survives a transient backend hiccup instead of
    // silently disappearing.
    if let Some(payload) = state.pending_osc52_copy.take() {
        let seq = clipboard::osc52_sequence(&payload);
        let write_result = {
            let backend = terminal.backend_mut();
            backend
                .write_all(seq.as_bytes())
                .and_then(|_| backend.flush())
        };
        if let Err(err) = write_result {
            state.pending_osc52_copy = Some(payload);
            return Err(err);
        }
    }

    // Flush a queued copy to the sinks that need a process or a platform call.
    // Queued by input for the same reason as the OSC 52 payload above: a key
    // press must not block the loop on `tmux set-buffer` or on `arboard`.
    if let Some(payload) = state.pending_clipboard_copy.take()
        && !clipboard::copy_to_clipboards(&payload)
    {
        state.set_flash("copy failed");
    }

    Ok(())
}

/// Write OSC 8 hyperlink escape sequences over already-rendered PR text.
pub(super) fn write_hyperlink_overlays(
    backend: &mut CrosstermBackend<io::Stdout>,
    overlays: &[HyperlinkOverlay],
) -> io::Result<()> {
    for overlay in overlays {
        execute!(backend, MoveTo(overlay.x, overlay.y))?;
        // OSC 8: open hyperlink
        write!(backend, "\x1b]8;;{}\x1b\\", overlay.url)?;
        // Re-write the text so the terminal associates these cells with the link
        write!(backend, "{}", overlay.text)?;
        // OSC 8: close hyperlink
        write!(backend, "\x1b]8;;\x1b\\")?;
        backend.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_redraw_restores_unchanged_cells_after_backend_damage() {
        use ratatui::backend::{Backend, TestBackend};
        use ratatui::style::Style;
        let mut terminal = Terminal::new(TestBackend::new(20, 2)).unwrap();
        let paint = |terminal: &mut Terminal<TestBackend>| {
            terminal
                .current_buffer_mut()
                .set_string(0, 1, "Usage 123", Style::default());
            terminal.flush().unwrap();
            terminal.swap_buffers();
        };
        paint(&mut terminal);
        terminal.backend_mut().clear().unwrap();
        paint(&mut terminal);
        // An ordinary diff cannot restore unchanged cells removed by the terminal.
        assert_eq!(terminal.backend().buffer()[(0, 1)].symbol(), " ");
        terminal.clear().unwrap();
        paint(&mut terminal);
        assert_eq!(terminal.backend().buffer()[(0, 1)].symbol(), "U");
        assert_eq!(terminal.backend().buffer()[(8, 1)].symbol(), "3");
    }

    #[test]
    fn resize_invalidates_even_at_the_same_size() {
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        assert!(requires_full_redraw(&Event::Resize(35, 55)));
        assert!(requires_full_redraw(&Event::Resize(35, 49)));
        assert!(requires_full_redraw(&Event::Resize(35, 55)));
        assert!(!requires_full_redraw(&Event::Key(KeyEvent::new(
            KeyCode::Char('l'),
            KeyModifiers::CONTROL,
        ))));
        assert!(!requires_full_redraw(&Event::Key(KeyEvent::new(
            KeyCode::Char('l'),
            KeyModifiers::NONE,
        ))));
    }
}
