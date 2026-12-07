use signal_hook::{
    consts::{SIGHUP, SIGINT, SIGTERM},
    iterator::Signals,
};
use snow_client::{error::Error, import::MAX_URI_BYTES};
use std::{
    fs::{File, OpenOptions},
    io::{self, IsTerminal, Read, Write},
    mem::MaybeUninit,
    os::fd::AsRawFd,
    sync::Mutex,
};

static TERMINAL_CHANGE: Mutex<()> = Mutex::new(());

struct Terminal {
    file: File,
    original: libc::termios,
}

impl Terminal {
    fn open() -> Result<Self, Error> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .map_err(|_| Error::InvalidInput)?;
        let mut original = MaybeUninit::uninit();
        // SAFETY: tcgetattr initializes termios on success; file keeps the FD alive.
        if unsafe { libc::tcgetattr(file.as_raw_fd(), original.as_mut_ptr()) } != 0 {
            return Err(Error::InvalidInput);
        }
        Ok(Self {
            file,
            original: unsafe { original.assume_init() },
        })
    }

    fn restore(&self) {
        let _change = TERMINAL_CHANGE.lock().unwrap_or_else(|e| e.into_inner());
        self.restore_unlocked();
    }

    fn restore_unlocked(&self) {
        // SAFETY: valid tty FD and a termios snapshot obtained from that device.
        unsafe {
            libc::tcsetattr(self.file.as_raw_fd(), libc::TCSANOW, &self.original);
        }
    }

    fn raw(&self) -> Result<(), Error> {
        let _change = TERMINAL_CHANGE.lock().unwrap_or_else(|e| e.into_inner());
        let mut raw = self.original;
        raw.c_lflag &= !(libc::ECHO | libc::ECHONL | libc::ICANON | libc::ISIG);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        // SAFETY: same valid FD and initialized termios structure.
        if unsafe { libc::tcsetattr(self.file.as_raw_fd(), libc::TCSANOW, &raw) } != 0 {
            return Err(Error::InvalidInput);
        }
        Ok(())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Signal handlers notify a thread; restoration happens outside signal context.
pub fn install_cleanup() -> Result<(), Error> {
    if !io::stdin().is_terminal() {
        return Ok(());
    }
    let terminal = Terminal::open()?;
    let mut signals = Signals::new([SIGINT, SIGTERM, SIGHUP]).map_err(|_| Error::InvalidInput)?;
    std::thread::Builder::new()
        .name("terminal-cleanup".into())
        .spawn(move || {
            if let Some(signal) = signals.forever().next() {
                // Prevent the input thread from re-entering raw mode between
                // restoration and process termination.
                let _change = TERMINAL_CHANGE.lock().unwrap_or_else(|e| e.into_inner());
                terminal.restore_unlocked();
                std::process::exit(128 + signal);
            }
        })
        .map_err(|_| Error::InvalidInput)?;
    Ok(())
}

pub fn read_secret() -> Result<String, Error> {
    let mut terminal = Terminal::open()?;
    let reader = terminal
        .file
        .try_clone()
        .map_err(|_| Error::InvalidInput)?
        .take(MAX_URI_BYTES as u64 + 1);
    terminal.raw()?;
    // Our guard owns tty configuration. The library handles UTF-8/editing over a
    // bounded reader, rather than allocating an unbounded hidden input string.
    let config = rpassword::ConfigBuilder::new()
        .input_reader(reader)
        .output_discard()
        .build();
    // Keep stdout machine-readable when the installer captures the JSON reply.
    write!(terminal.file, "VPN URI (ввод скрыт): ")
        .and_then(|_| terminal.file.flush())
        .map_err(|_| Error::InvalidInput)?;
    let result = rpassword::read_password_with_config(config)
        .map_err(|_| Error::InvalidInput)
        .and_then(|secret| {
            if secret.len() > MAX_URI_BYTES {
                Err(Error::Limit)
            } else {
                Ok(secret)
            }
        });
    if result.is_err() {
        // Do not expose bytes already queued after an oversized/cancelled paste.
        // SAFETY: the guard keeps this tty FD alive.
        unsafe {
            libc::tcflush(terminal.file.as_raw_fd(), libc::TCIFLUSH);
        }
    }
    terminal.restore();
    writeln!(terminal.file).map_err(|_| Error::InvalidInput)?;
    result
}
