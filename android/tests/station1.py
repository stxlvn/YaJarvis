"""Station 1 boot and fallback tests. Run only extracted functions against temporary files."""
from pathlib import Path
import shlex
import subprocess
import tempfile
import unittest

SCRIPT = (Path(__file__).resolve().parents[2] / "station/jarvisd.sh").read_text()


def function(name):
    start = SCRIPT.index("\n" + name + "() ") + 1
    end = "\n)" if SCRIPT[start:].startswith(name + "() (") else "\n}"
    return SCRIPT[start:SCRIPT.index(end, start) + len(end)]


class Boot(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.file = self.root / "start.sh"
        self.line = "/system/bin/sh " + str(self.root) + "/jarvisd.sh boot > /dev/null 2>&1 &\n"
        self.base = "D=" + shlex.quote(str(self.root)) + """
RUN=$D
BOOT_SCRIPT=$D/start.sh
LOG=$D/log
PID=$D/pid
LOOP=$D/loop
ANDROID=1
SHELL_BIN=/bin/sh
NO_ALICE=$D/no-alice
NO_ALICE_TRY=$D/no-alice.trying
NO_ALICE_FAILED=$D/no-alice.failed
QUIET_ACTIVE=$D/no-alice.active
"""
        self.base += function("android_boot_script").replace("/data/local/jarvis/data", str(self.root)) + "\n"

    def run_sh(self, body, success=True):
        result = subprocess.run(["sh", "-c", self.base + body], cwd=self.root, capture_output=True, timeout=5)
        self.assertEqual(result.returncode == 0, success, result.stderr)
        return result.stdout

    def test_backup_newline_idempotence_and_removal(self):
        source = "#!/bin/sh\n# other jarvisd.sh boot\nprintf hello"
        self.file.write_text(source)
        self.file.chmod(0o750)
        for _ in range(2):
            self.run_sh("android_boot_script on")
            self.assertEqual(self.file.read_text(), source + "\n" + self.line)
            self.assertEqual((self.root / "start.sh.pre-yajarvis").read_text(), source)
            self.assertEqual(self.file.stat().st_mode & 0o777, 0o750)
        self.file.write_text(self.file.read_text() + "echo later\n")
        for _ in range(2):
            self.run_sh("android_boot_script off")
            self.assertEqual(self.file.read_text(), source + "\necho later\n")

    def test_missing_invalid_or_symlink_boot_file(self):
        self.run_sh("android_boot_script on", False)
        self.assertFalse(self.file.exists())
        self.file.write_text("if then\n")
        self.run_sh("android_boot_script on", False)
        self.assertEqual(self.file.read_text(), "if then\n")
        self.file.unlink()
        self.file.symlink_to(self.root / "other")
        self.run_sh("android_boot_script on", False)
        self.assertFalse((self.root / "other").exists())

    def prepare_quiet(self):
        for name in ("vqe_tap.so", "alice_mute.so", "no-alice"):
            (self.root / name).touch()
        self.base += """
running() { return 0; }
sleep() { :; }
sync() { :; }
stop() { echo stop; }
start() { echo start; }
voice_quiet_loaded() { return 0; }
fake_busybox() {
    [ "$1" = wget ] || exit 1
    cat "$D/health"
}
"""
        for name in ("quiet_fail", "android_quiet_begin", "android_quiet_healthy", "android_quiet_watch"):
            self.base += function(name).replace("/system/bin/busybox-smp", "fake_busybox") + "\n"
        self.assertNotIn("reboot", self.base)
        self.run_sh("android_quiet_begin")
        self.assertTrue((self.root / "no-alice.trying").exists())

    def test_confirms_local_health_without_wifi(self):
        self.prepare_quiet()
        (self.root / "health").write_text('{"ready":true,"mic":true}')
        self.run_sh("android_quiet_healthy", False)
        (self.root / "port").write_text("8080")
        self.assertEqual(self.run_sh("android_quiet_watch"), b"")
        self.assertTrue((self.root / "no-alice").exists())
        self.assertTrue((self.root / "no-alice.active").exists())
        self.assertFalse((self.root / "no-alice.trying").exists())

    def test_failed_mic_restarts_only_jarvis_once(self):
        self.prepare_quiet()
        (self.root / "health").write_text('{"ready":true,"mic":false}')
        (self.root / "port").write_text("8080")
        self.assertEqual(self.run_sh("android_quiet_watch"), b"stop\nstart\n")
        self.assertEqual(self.run_sh("android_quiet_watch"), b"")
        self.assertTrue((self.root / "no-alice.failed").exists())
        for name in ("no-alice", "no-alice.trying", "no-alice.active"):
            self.assertFalse((self.root / name).exists())

    def test_interrupted_boot_does_not_repeat(self):
        self.prepare_quiet()
        self.run_sh("android_quiet_begin")
        self.assertFalse((self.root / "no-alice.trying").exists())
        self.assertFalse((self.root / "no-alice.active").exists())
        self.assertTrue((self.root / "no-alice.failed").exists())


if __name__ == "__main__":
    unittest.main()
