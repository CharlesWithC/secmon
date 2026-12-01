use std::io;
use std::ops::{Deref, DerefMut};
use std::process::{Child, Command};

/// `process::Child` that kills itself when dropped.
pub struct AutokillChild(Option<Child>);

impl AutokillChild {
    pub fn spawn(cmd: &mut Command) -> io::Result<Self> {
        cmd.spawn().map(|c| Self(Some(c)))
    }

    pub fn kill(&mut self) -> io::Result<()> {
        Child::kill(self)?;
        Child::wait(self)?; // reap
        Ok(())
    }
}

impl Deref for AutokillChild {
    type Target = Child;
    fn deref(&self) -> &Child {
        self.0.as_ref().unwrap()
    }
}

impl DerefMut for AutokillChild {
    fn deref_mut(&mut self) -> &mut Child {
        self.0.as_mut().unwrap()
    }
}

impl Drop for AutokillChild {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait(); // reap
        }
    }
}
