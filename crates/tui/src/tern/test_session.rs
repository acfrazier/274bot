//! A TSP session over an in-memory terminal: the program's side of the pipes
//! is a real [`Session`], Tern's side answers `hello` and is fed events as
//! the bytes Tern writes.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;
use std::time::Duration;

use serde_json::{json, Value};
use tern_sdk::term::Terminal;
use tern_sdk::{Options, Session};

#[derive(Default)]
struct Pipes {
    input: VecDeque<Vec<u8>>,
}

struct Tern {
    pipes: Rc<RefCell<Pipes>>,
}

impl Terminal for Tern {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.windows(7).any(|window| window == b"tsp;q;{") {
            let hello = json!({"r": "hello", "v": 1, "term": "tern", "ver": "0.4.3",
                "kinds": ["col", "row", "text", "image", "table", "button"],
                "features": ["styles"], "apc": 262144, "credits": 4,
                "cols": 160, "dark": true, "reduceMotion": false});
            let mut input = self.pipes.borrow_mut();
            input
                .input
                .push_back(format!("\x1b_tsp;r;{hello}\x1b\\").into_bytes());
            input.input.push_back(b"\x1b[?62;52;c".to_vec());
        }
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], _timeout: Option<Duration>) -> io::Result<Option<usize>> {
        let Some(chunk) = self.pipes.borrow_mut().input.pop_front() else {
            return Ok(None);
        };
        buf[..chunk.len()].copy_from_slice(&chunk);
        Ok(Some(chunk.len()))
    }
}

/// A connected session and the pipe events are fed through.
pub struct Wire {
    pipes: Rc<RefCell<Pipes>>,
}

impl Wire {
    /// Tern writes `event` (as `{"ev": ..}`) to the program.
    pub fn feed(&self, event: &Value) {
        let bytes = format!("\x1b_tsp;e;{event}\x1b\\").into_bytes();
        self.pipes.borrow_mut().input.push_back(bytes);
    }
}

pub fn connect<M>() -> (Session<M>, Wire) {
    let pipes = Rc::new(RefCell::new(Pipes::default()));
    let session = Session::with_terminal(
        Tern {
            pipes: Rc::clone(&pipes),
        },
        Options::new().record(None).timeout(Duration::from_secs(5)),
    )
    .expect("the handshake runs")
    .expect("Tern answers");
    (session, Wire { pipes })
}
