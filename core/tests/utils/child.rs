use std::io::{self, Read};
use std::ops::{Deref, DerefMut};
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::thread;

/// Custom `process::Child` wrapper that:
/// - kills itself when dropped
/// - drains `stdout` and `stderr` into `output`
/// - supports peeking and seeking on output
pub struct DaemonChild {
    child: Option<Child>,
    buffer: Arc<Mutex<Vec<u8>>>,
}

impl DaemonChild {
    pub fn spawn(cmd: &mut Command) -> io::Result<Self> {
        let (mut reader, writer) = io::pipe()?;
        let cmd = cmd.stdout(writer.try_clone()?).stderr(writer);
        let child = cmd.spawn()?;

        let buffer = Arc::new(Mutex::new(Vec::new()));

        let buffer_t = buffer.clone();
        thread::spawn(move || {
            // thread is terminated when child is killed => reader errors
            let mut chunk = [0u8; 4096];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) | Err(_) => break, // EOF or error
                    Ok(n) => {
                        buffer_t.lock().unwrap().extend_from_slice(&chunk[..n]);
                    }
                }
            }
        });

        Ok(Self {
            child: Some(child),
            buffer,
        })
    }

    /// Forces child to exit, and waits for it to exit completely.
    pub fn kill(&mut self) -> io::Result<()> {
        if let Some(child) = self.child.as_mut() {
            child.kill()?;
            child.wait()?; // reap
        }
        Ok(())
    }

    /// Returns next `n` bytes of output without advancing cursor.
    pub fn peek(&self, n: usize) -> Vec<u8> {
        self.buffer
            .lock()
            .unwrap()
            .iter()
            .take(n)
            .cloned()
            .collect()
    }

    /// Returns next `n` bytes of output and advance cursor.
    pub fn seek(&mut self, n: usize) -> Vec<u8> {
        let buf = &mut self.buffer.lock().unwrap();
        let len = buf.len();
        buf.drain(..n.min(len)).collect()
    }
}

impl Deref for DaemonChild {
    type Target = Child;
    fn deref(&self) -> &Child {
        self.child.as_ref().unwrap()
    }
}

impl DerefMut for DaemonChild {
    fn deref_mut(&mut self) -> &mut Child {
        self.child.as_mut().unwrap()
    }
}

impl Drop for DaemonChild {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}
