use crate::error::Error;
use std::{
    fs::File,
    io::{self, Read},
    mem,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::net::UnixStream,
    },
    process::Stdio,
};

pub struct Foreground {
    stdio: [OwnedFd; 3],
    pub(super) completion: OwnedFd,
}

impl Foreground {
    pub(super) fn from_fds(fds: Vec<OwnedFd>) -> Result<Self, Error> {
        let [input, output, error, completion] =
            <[OwnedFd; 4]>::try_from(fds).map_err(|_| Error::Protocol)?;
        for (option, expected) in [
            (libc::SO_DOMAIN, libc::AF_UNIX),
            (libc::SO_TYPE, libc::SOCK_STREAM),
        ] {
            let mut value = 0_i32;
            let mut length = mem::size_of_val(&value) as libc::socklen_t;
            // SAFETY: the buffer is writable and large enough for a socket option integer.
            if unsafe {
                libc::getsockopt(
                    completion.as_raw_fd(),
                    libc::SOL_SOCKET,
                    option,
                    (&mut value as *mut i32).cast(),
                    &mut length,
                )
            } != 0
                || value != expected
            {
                return Err(Error::Protocol);
            }
        }
        Ok(Self {
            stdio: [input, output, error],
            completion,
        })
    }

    pub(super) fn into_stdio(self) -> ([Stdio; 3], OwnedFd) {
        (
            self.stdio.map(|fd| Stdio::from(File::from(fd))),
            self.completion,
        )
    }
}

// Called in the bounded spawn worker after the child has dropped privileges.
// In particular, never attach a pre-existing host socket to a namespaced app.
pub(super) fn validate_stdio() -> io::Result<()> {
    for fd in [0, 1, 2] {
        let mut stat: libc::stat = unsafe { mem::zeroed() };
        // SAFETY: fstat fills the stack buffer for an inherited descriptor.
        if unsafe { libc::fstat(fd, &mut stat) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if !matches!(
            stat.st_mode & libc::S_IFMT,
            libc::S_IFREG | libc::S_IFCHR | libc::S_IFIFO
        ) {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
    }
    Ok(())
}

pub(super) fn send_fds(socket: RawFd, byte: u8, fds: &[RawFd]) -> io::Result<()> {
    let mut buffer = [0_usize; 8];
    let mut byte = byte;
    let mut iov = libc::iovec {
        iov_base: (&mut byte as *mut u8).cast(),
        iov_len: 1,
    };
    let mut msg: libc::msghdr = unsafe { mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    if !fds.is_empty() {
        let bytes = mem::size_of_val(fds) as u32;
        // SAFETY: the aligned control buffer has room for up to four descriptors.
        unsafe {
            msg.msg_controllen = libc::CMSG_SPACE(bytes) as usize;
            assert!(msg.msg_controllen <= mem::size_of_val(&buffer));
            msg.msg_control = buffer.as_mut_ptr().cast();
            let header = libc::CMSG_FIRSTHDR(&msg);
            (*header).cmsg_len = libc::CMSG_LEN(bytes) as usize;
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            std::ptr::copy_nonoverlapping(fds.as_ptr(), libc::CMSG_DATA(header).cast(), fds.len());
        }
    }
    // SAFETY: the message points to live buffers until sendmsg returns.
    if unsafe { libc::sendmsg(socket, &msg, libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT) } != 1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn receive_fds(socket: &UnixStream) -> io::Result<(u8, Vec<OwnedFd>)> {
    let mut buffer = [0_usize; 8];
    let mut byte = 0_u8;
    let mut iov = libc::iovec {
        iov_base: (&mut byte as *mut u8).cast(),
        iov_len: 1,
    };
    let mut msg: libc::msghdr = unsafe { mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = buffer.as_mut_ptr().cast();
    msg.msg_controllen = mem::size_of_val(&buffer);
    // SAFETY: the stack buffers are writable. The kernel supplies the control
    // headers and installs each received descriptor with close-on-exec.
    unsafe {
        match libc::recvmsg(socket.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC) {
            1 => (),
            0 => return Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
            _ => return Err(io::Error::last_os_error()),
        }
        let mut fds = Vec::new();
        let mut header = libc::CMSG_FIRSTHDR(&msg);
        while !header.is_null() {
            if (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_RIGHTS {
                let count =
                    ((*header).cmsg_len - libc::CMSG_LEN(0) as usize) / mem::size_of::<RawFd>();
                let data = libc::CMSG_DATA(header).cast::<RawFd>();
                for index in 0..count {
                    fds.push(OwnedFd::from_raw_fd(*data.add(index)));
                }
            }
            header = libc::CMSG_NXTHDR(&msg, header);
        }
        if msg.msg_flags & libc::MSG_CTRUNC != 0 {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok((byte, fds))
    }
}

pub(super) fn report_pid(completion: &OwnedFd, pid: u32) -> io::Result<()> {
    // SAFETY: pidfd_open returns a new descriptor for this unreaped child.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd as RawFd) };
    send_fds(completion.as_raw_fd(), 0, &[fd.as_raw_fd()])
}

pub(super) fn report_exit(completion: &OwnedFd, code: u8) {
    // SAFETY: send reads one stack byte and never waits on the client.
    unsafe {
        libc::send(
            completion.as_raw_fd(),
            (&code as *const u8).cast(),
            1,
            libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
        );
    }
}

pub(super) fn wait(
    mut completion: UnixStream,
    mut signals: signal_hook::iterator::Signals,
) -> Result<u8, Error> {
    completion
        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
        .map_err(|_| Error::Protocol)?;
    let (0, fds) = receive_fds(&completion).map_err(|_| Error::OperationUnconfirmed)? else {
        return Err(Error::Protocol);
    };
    let [pid] = <[OwnedFd; 1]>::try_from(fds).map_err(|_| Error::Protocol)?;
    completion
        .set_read_timeout(None)
        .map_err(|_| Error::Protocol)?;
    let handle = signals.handle();
    let forwarder = std::thread::Builder::new()
        .spawn(move || {
            for signal in signals.forever() {
                // SAFETY: the pidfd targets this app even if its numeric PID is reused.
                unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        pid.as_raw_fd(),
                        signal,
                        std::ptr::null::<libc::siginfo_t>(),
                        0,
                    );
                }
            }
        })
        .map_err(|_| Error::Backend)?;
    let mut status = [0_u8; 1];
    let result = completion
        .read_exact(&mut status)
        .map(|()| status[0])
        .map_err(|_| Error::OperationUnconfirmed);
    handle.close();
    let _ = forwarder.join();
    result
}
