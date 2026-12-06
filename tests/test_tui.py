"""Linux PTY smoke tests. Only synthetic credentials and private temp storage."""
import errno
import json
import os
from pathlib import Path
import pty
import select
import signal
import tempfile
import termios
import time
import unittest

BIN = Path(__file__).resolve().parents[1] / "target/debug/snow-client"
URI = "hysteria2://SYNTHETIC_TTY_PASSWORD@example.invalid:443#PTY"


class Terminal:
    def __init__(self, data):
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.execv(str(BIN), [str(BIN), "--data-dir", str(data), "tui"])
        self.output = b""
        self.pending = b""
        self.finished = False

    def until(self, token):
        expected = token.encode()
        deadline = time.monotonic() + 8
        while expected not in self.pending:
            if time.monotonic() > deadline:
                raise AssertionError("terminal prompt timeout")
            if select.select([self.fd], [], [], .1)[0]:
                try:
                    chunk = os.read(self.fd, 65536)
                except OSError as error:
                    if error.errno == errno.EIO:
                        raise AssertionError("terminal exited before prompt") from None
                    raise
                if not chunk:
                    raise AssertionError("terminal closed before prompt")
                self.output += chunk
                self.pending += chunk
        self.pending = self.pending.split(expected, 1)[1]

    def send(self, value):
        os.write(self.fd, value.encode())

    def wait(self):
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            pid, status = os.waitpid(self.pid, os.WNOHANG)
            if pid:
                self.finished = True
                return status
            time.sleep(.02)
        raise AssertionError("terminal process did not exit")

    def close(self):
        if not self.finished:
            os.kill(self.pid, signal.SIGKILL)
            os.waitpid(self.pid, 0)
        os.close(self.fd)


class TuiTests(unittest.TestCase):
    def test_hidden_import_selection_and_echo_restore(self):
        with tempfile.TemporaryDirectory(prefix="snow-client-pty-") as tmp:
            data = Path(tmp) / "data"
            terminal = Terminal(data)
            try:
                terminal.until("> ")
                terminal.send("2\n")
                terminal.until("VPN URI (ввод скрыт): ")
                terminal.send(URI + "\n")
                terminal.until("Имя (Enter — из ключа): ")
                self.assertTrue(termios.tcgetattr(terminal.fd)[3] & termios.ECHO)
                self.assertNotIn(b"SYNTHETIC_TTY_PASSWORD", terminal.output)
                terminal.send("TTY profile\n")
                terminal.until("> ")
                terminal.send("3\n")
                terminal.until("Номер профиля: ")
                terminal.send("1\n")
                terminal.until("Предпочтение сохранено.")
                terminal.until("> ")
                terminal.send("0\n")
                self.assertEqual(os.waitstatus_to_exitcode(terminal.wait()), 0)
                catalog = json.loads((data / "profiles.json").read_text())
                self.assertEqual(catalog["selected"], catalog["profiles"][0]["id"])
                self.assertEqual(catalog["profiles"][0]["name"], "TTY profile")
                self.assertNotIn(b"SYNTHETIC_TTY_PASSWORD", terminal.output)
            finally:
                terminal.close()

    def test_ctrl_c_restores_echo_during_hidden_input(self):
        with tempfile.TemporaryDirectory(prefix="snow-client-pty-") as tmp:
            terminal = Terminal(Path(tmp) / "data")
            try:
                terminal.until("> ")
                terminal.send("2\n")
                terminal.until("VPN URI (ввод скрыт): ")
                terminal.send("\x03")
                status = terminal.wait()
                self.assertNotEqual(os.waitstatus_to_exitcode(status), 0)
                self.assertTrue(termios.tcgetattr(terminal.fd)[3] & termios.ECHO)
            finally:
                terminal.close()

    def test_sigterm_restores_echo_during_hidden_input(self):
        with tempfile.TemporaryDirectory(prefix="snow-client-pty-") as tmp:
            terminal = Terminal(Path(tmp) / "data")
            try:
                terminal.until("> ")
                terminal.send("2\n")
                terminal.until("VPN URI (ввод скрыт): ")
                os.kill(terminal.pid, signal.SIGTERM)
                self.assertNotEqual(os.waitstatus_to_exitcode(terminal.wait()), 0)
                self.assertTrue(termios.tcgetattr(terminal.fd)[3] & termios.ECHO)
            finally:
                terminal.close()

    def test_oversized_hidden_paste_is_bounded_and_echo_is_restored(self):
        with tempfile.TemporaryDirectory(prefix="snow-client-pty-") as tmp:
            terminal = Terminal(Path(tmp) / "data")
            try:
                terminal.until("> ")
                terminal.send("2\n")
                terminal.until("VPN URI (ввод скрыт): ")
                terminal.send("a" * (16 * 1024 + 1))
                terminal.until("limit_exceeded")
                self.assertTrue(termios.tcgetattr(terminal.fd)[3] & termios.ECHO)
                terminal.until("> ")
                terminal.send("0\n")
                self.assertEqual(os.waitstatus_to_exitcode(terminal.wait()), 0)
            finally:
                terminal.close()


if __name__ == "__main__":
    unittest.main()
