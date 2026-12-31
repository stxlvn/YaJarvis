"""Host tests for the foreground launcher. No ADB, audio devices or Internet."""
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest


class Preview(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir="/tmp")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.env = dict(PATH=f"{self.root}:/usr/bin:/bin", USER_ID="2000", PYTHON=sys.executable,
                        MODEL="yandexstation_2", REV="5", SDK="28", ABI="arm64-v8a", AAUDIO="yes", FALLBACK="no")
        shutil.copy(Path(__file__).resolve().parents[1] / "max-rev5.sh", self.root)
        self.stub("id", 'echo "$USER_ID"')
        self.stub("getprop", """case "$1" in
            ro.product.model) echo "$MODEL";;
            ro.boot.hardware.revision) echo "$REV";;
            ro.build.version.sdk) echo "$SDK";;
            ro.product.cpu.abi) echo "$ABI";;
            *) exit 2;;
        esac""")
        self.stub("aaudio-sink", 'test "$#" = 0 && ! read -r line && test "$AAUDIO" = yes')
        self.stub("mini1-pcm", "exit 1")
        self.stub("vqe-bridge", """if [ "$1" = --help ]; then exit 0; fi
echo "$$ $*" > bridge.started
case "$*" in *--multi-sock*) if [ "$FALLBACK" = yes ]; then touch extra.failed; exit 3; fi ;; esac
exec sleep 20""")
        self.stub("jarvisd", """if [ "$1" = --version ]; then echo 0.11.7; exit 0; fi
test "$JARVIS_NO_AUTOUPDATE:$JARVIS_NO_COUNTER" = 1:1
echo "$$ $*" > core.started
exec "$PYTHON" -I -c 'import socket, time; s = [socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) for _ in range(3)]; [a.bind(".max-run/" + n + ".sock") for a, n in zip(s, ["multi", "raw_mic", "mic"])]; time.sleep(20)'""")

    def stub(self, name, script):
        p = self.root / name
        p.write_text("#!/bin/sh\nset -eu\n" + script + "\n")
        p.chmod(0o700)

    def invoke(self, *args, **changes):
        return subprocess.run(["sh", "max-rev5.sh", *args], env=dict(self.env, **changes),
                              cwd=self.root, capture_output=True, timeout=4)

    def test_check_is_default_and_never_opens_audio(self):
        self.assertEqual(self.invoke().returncode, 0)
        self.assertFalse((self.root / ".max-run").exists())
        self.assertFalse(list(self.root.glob("*.started")))

    def test_optional_command_recognizer_is_checked_without_running_it(self):
        helper = self.root / "spotcmd"
        self.stub("spotcmd", "touch spotcmd.started")
        self.assertEqual(self.invoke().returncode, 0)
        self.assertFalse((self.root / "spotcmd.started").exists())
        helper.chmod(0o600)
        self.assertNotEqual(self.invoke().returncode, 0)
        helper.unlink()
        helper.symlink_to("jarvisd")
        self.assertNotEqual(self.invoke().returncode, 0)
        helper.unlink()
        helper.symlink_to("missing")
        self.assertNotEqual(self.invoke().returncode, 0)

    def test_refuse_wrong_target_before_launch(self):
        for key, value in (("MODEL", "other"), ("REV", "1"), ("SDK", "26"),
                           ("ABI", "armeabi-v7a"), ("USER_ID", "0"), ("AAUDIO", "no")):
            with self.subTest(key=key):
                self.assertNotEqual(self.invoke("--voice", **{key: value}).returncode, 0)
        self.assertNotEqual(self.invoke("--unknown").returncode, 0)
        (self.root / "mini1-pcm").chmod(0o600)
        self.assertNotEqual(self.invoke("--voice").returncode, 0)
        self.assertFalse(list(self.root.glob("*.started")))

    def test_reject_legacy_or_busy_directory(self):
        flag = self.root / "no-alice"
        flag.touch()
        self.assertNotEqual(self.invoke("--voice").returncode, 0)
        flag.unlink()
        (self.root / ".max-run").mkdir()
        self.assertNotEqual(self.invoke("--voice").returncode, 0)
        self.assertFalse(list(self.root.glob("*.started")))

    def launch(self, mode):
        proc = subprocess.Popen(["sh", "max-rev5.sh", mode], env=self.env, cwd=self.root,
                                stdout=subprocess.DEVNULL, start_new_session=True)
        try:
            for _ in range(80):
                if proc.poll() is not None:
                    self.fail("launcher stopped unexpectedly")
                if (self.root / ".max-run/mic.sock").is_socket() and (
                    mode == "--panel" or (self.root / "bridge.started").exists() and (
                        self.env["FALLBACK"] == "no" or
                        (self.root / "extra.failed").exists() and "--multi-sock" not in (self.root / "bridge.started").read_text()
                    )
                ):
                    break
                time.sleep(0.05)
            else:
                self.fail("launcher timed out")
            self.assertIn("-listen 127.0.0.1:8081", (self.root / "core.started").read_text())
            self.assertEqual((self.root / "bridge.started").exists(), mode == "--voice")
            if mode == "--voice":
                args = (self.root / "bridge.started").read_text()
                self.assertEqual("--multi-sock" in args, self.env["FALLBACK"] == "no")
                self.assertEqual("--raw-sock" in args, self.env["FALLBACK"] == "no")
            proc.terminate()
            self.assertEqual(proc.wait(timeout=4), 130)
            self.assertFalse((self.root / ".max-run").exists())
            for f in self.root.glob("*.started"):
                with self.assertRaises(ProcessLookupError):
                    os.kill(int(f.read_text().split()[0]), 0)
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()

    def test_panel_only(self):
        self.launch("--panel")

    def test_falls_back_when_extra_channels_time_out(self):
        self.env["FALLBACK"] = "yes"
        self.launch("--voice")

    def test_voice_and_stop(self):
        self.launch("--panel")
        self.launch("--voice")


if __name__ == "__main__":
    unittest.main()
