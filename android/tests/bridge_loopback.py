"""Feed synthetic rev5 audio to a datagram receiver or a locally built Jarvis core."""
import json
import os
import sys
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import tempfile
import time
import unittest
import urllib.error
import urllib.request


ROOT = Path(__file__).resolve().parents[2]


def field(tag, data):
    def varint(v):
        return bytes([v]) if v < 128 else bytes([128 | (v & 127)]) + varint(v >> 7)
    return varint(tag * 8 + 2) + varint(len(data)) + data


def send_block(peer, pcm):
    channel = field(2, b"vqe") + field(3, pcm) + bytes.fromhex("38807d4000")
    packet = field(158, field(1, channel))
    wire = struct.pack("<I", len(packet)) + packet
    peer.sendall(wire[:2])
    peer.sendall(wire[2:])


def stop(proc):
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


class Loopback(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir="/tmp")
        self.addCleanup(tmp.cleanup)
        self.data = Path(tmp.name)
        self.sock = self.data / "mic.sock"
        exe = self.data / "bridge"
        subprocess.run([os.environ.get("CC", "cc"), "-std=c11", "-D_DARWIN_C_SOURCE",
                        "-Wall", "-Wextra", "-Werror", ROOT / "android/vqe_bridge.c",
                        "-o", exe], check=True)
        self.server = socket.socket()
        self.addCleanup(self.server.close)
        self.server.bind(("127.0.0.1", 0))
        self.server.listen(1)
        self.server.settimeout(4)
        self.command = [exe, "--sock", self.sock, "--port", str(self.server.getsockname()[1]),
                        "--fallback-port", "0", "--first-frame-timeout", "1"]

    def connect(self):
        proc = subprocess.Popen(self.command)
        self.addCleanup(stop, proc)
        peer, _ = self.server.accept()
        self.addCleanup(peer.close)
        peer.settimeout(2)
        with peer.makefile("rb") as incoming:
            self.assertEqual(incoming.read(9), bytes.fromhex("05000000fa09021a00"))
        return proc, peer

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux abstract sockets")
    def test_abstract_socket_and_fallback_to_main_channel(self):
        name = "yj-test-" + self.data.name
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as main, \
             socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as multi:
            main.bind("\0" + name + "/mic.sock")
            multi.bind("\0" + name + "/multi.sock")
            main.settimeout(2)
            multi.settimeout(2)
            self.command[2] = "@" + name + "/mic.sock"
            proc = subprocess.Popen([*self.command, "--multi-sock", "@" + name + "/multi.sock"])
            self.addCleanup(stop, proc)
            peer, _ = self.server.accept()
            self.addCleanup(peer.close)
            peer.settimeout(2)
            with peer.makefile("rb") as incoming:
                self.assertEqual(incoming.read(9), bytes.fromhex("05000000fa09021200"))
            pcm = struct.pack("<160h", *range(160))
            send_block(peer, pcm)
            self.assertEqual(main.recv(4096), pcm)
            self.assertEqual(multi.recv(4096), struct.pack("<480h", *(i for i in range(160) for _ in range(3))))

    def test_silent_peer_times_out(self):
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as receiver:
            receiver.bind(str(self.sock))
            proc, _ = self.connect()
            self.assertEqual(proc.wait(timeout=4), 3)

    def test_synthetic_stream(self):
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as receiver:
            receiver.bind(str(self.sock))
            receiver.settimeout(2)
            proc, peer = self.connect()
            sent = bytearray()
            received = bytearray()
            for i in range(5):
                pcm = bytes((x + i) % 251 for x in range(2048))
                sent.extend(pcm)
                send_block(peer, pcm)
                while len(sent) - len(received) >= 320:
                    piece = receiver.recv(4096)
                    self.assertEqual(len(piece), 320)
                    received.extend(piece)
            self.assertEqual(received, sent)
            # Once audio arrives the startup timeout must be disarmed.
            with self.assertRaises(subprocess.TimeoutExpired):
                proc.wait(timeout=1.2)
            proc.terminate()
            self.assertEqual(proc.wait(timeout=2), 0)

    def test_raw_and_multi_sockets(self):
        raw_sock = self.data / "raw_mic.sock"
        multi_sock = self.data / "multi.sock"
        exe = self.command[0]
        cmd = [exe, "--sock", self.sock, "--raw-sock", raw_sock, "--raw-gain", "4",
               "--multi-sock", multi_sock,
               "--port", str(self.server.getsockname()[1]), "--fallback-port", "0",
               "--first-frame-timeout", "1"]
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as r_vqe, \
             socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as r_raw, \
             socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as r_multi:
            for s, p in ((r_vqe, self.sock), (r_raw, raw_sock), (r_multi, multi_sock)):
                s.bind(str(p))
                s.settimeout(2)
            proc = subprocess.Popen(cmd)
            self.addCleanup(stop, proc)
            peer, _ = self.server.accept()
            self.addCleanup(peer.close)
            peer.settimeout(2)
            with peer.makefile("rb") as incoming:
                self.assertEqual(incoming.read(9), bytes.fromhex("05000000fa09021200"))

            vqe_pcm = struct.pack("<160h", *(100 + i for i in range(160)))
            raw_pcm = struct.pack("<160h", *(200 + i for i in range(160)))
            bnr_pcm = struct.pack("<160h", *(300 + i for i in range(160)))
            syn_pcm = struct.pack("<160h", *(400 + i for i in range(160)))
            tail = bytes.fromhex("38807d4000")
            packet = field(158, b"".join([
                field(1, field(2, b"raw_mic_0") + field(3, raw_pcm) + tail),
                field(1, field(2, b"raw_sync_mic_main") + field(3, syn_pcm) + tail),
                field(1, field(2, b"vqe") + field(3, vqe_pcm) + tail),
                field(1, field(2, b"vqe_bnr") + field(3, bnr_pcm) + tail),
            ]))
            peer.sendall(struct.pack("<I", len(packet)) + packet)

            self.assertEqual(r_vqe.recv(4096), vqe_pcm)
            expected_raw = struct.pack("<160h", *((200 + i) * 4 for i in range(160)))
            self.assertEqual(r_raw.recv(4096), expected_raw)
            triplets = r_multi.recv(4096)
            self.assertEqual(len(triplets), 960)
            self.assertEqual(struct.unpack_from("<3h", triplets, 0), (100, 300, 400))
            self.assertEqual(struct.unpack_from("<3h", triplets, 159 * 6), (259, 459, 559))
            proc.terminate()
            self.assertEqual(proc.wait(timeout=2), 0)

    def test_directional_beam_selection(self):
        multi_sock = self.data / "multi_bf.sock"
        exe = self.command[0]
        cmd = [exe, "--sock", self.sock, "--multi-sock", multi_sock,
               "--port", str(self.server.getsockname()[1]), "--fallback-port", "0",
               "--first-frame-timeout", "1"]
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as r_vqe, \
             socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as r_multi:
            for s, p in ((r_vqe, self.sock), (r_multi, multi_sock)):
                s.bind(str(p))
                s.settimeout(2)
            proc = subprocess.Popen(cmd)
            self.addCleanup(stop, proc)
            peer, _ = self.server.accept()
            self.addCleanup(peer.close)
            peer.settimeout(2)
            with peer.makefile("rb") as incoming:
                self.assertEqual(incoming.read(9), bytes.fromhex("05000000fa09021200"))

            vqe_pcm = struct.pack("<160h", *(10 for _ in range(160)))
            syn_pcm = struct.pack("<160h", *(20 for _ in range(160)))
            quiet_bf = struct.pack("<160h", *(3 for _ in range(160)))
            loud_bf3 = struct.pack("<160h", *((500 if (i & 1) else -500) for i in range(160)))
            tail = bytes.fromhex("38807d4000")
            chans = [
                field(1, field(2, b"vqe") + field(3, vqe_pcm) + tail),
                field(1, field(2, b"raw_sync_mic_main") + field(3, syn_pcm) + tail),
            ]
            for b in range(6):
                pcm = loud_bf3 if b == 3 else quiet_bf
                chans.append(field(1, field(2, f"vqe_bf_{b}".encode()) + field(3, pcm) + tail))
            packet = field(158, b"".join(chans))
            peer.sendall(struct.pack("<I", len(packet)) + packet)

            _ = r_vqe.recv(4096)
            triplets = r_multi.recv(4096)
            self.assertEqual(len(triplets), 960)
            self.assertEqual(struct.unpack_from("<3h", triplets, 0), (10, -500, 20))
            self.assertEqual(struct.unpack_from("<3h", triplets, 6), (10, 500, 20))
            proc.terminate()
            self.assertEqual(proc.wait(timeout=2), 0)

    @unittest.skipUnless(os.environ.get("JARVIS_TEST_CORE"), "set JARVIS_TEST_CORE for integration")
    def test_core(self):
        shutil.copy(ROOT / "models/wake.bin", self.data)
        with socket.socket() as reserve:
            reserve.bind(("127.0.0.1", 0))
            addr = "127.0.0.1:%d" % reserve.getsockname()[1]
        core = subprocess.Popen([os.environ["JARVIS_TEST_CORE"], "-data", self.data,
                                 "-listen", addr, "-mic", self.sock],
                                env={**os.environ, "JARVIS_NO_AUTOUPDATE": "1", "JARVIS_NO_COUNTER": "1"})
        self.addCleanup(stop, core)
        local = urllib.request.build_opener(urllib.request.ProxyHandler({}))

        def wait_mic(expected, timeout):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                self.assertIsNone(core.poll(), "core exited")
                if self.sock.is_socket():
                    try:
                        with local.open(f"http://{addr}/healthz", timeout=1) as response:
                            health = json.load(response)
                        if health["ready"] and health["mic"] is expected:
                            return
                    except urllib.error.URLError as exc:
                        if not isinstance(exc.reason, ConnectionRefusedError):
                            raise
                time.sleep(0.05)
            self.fail(f"core did not reach ready=true, mic={expected}")

        wait_mic(False, 15)
        _, peer = self.connect()
        send_block(peer, bytes(2048))
        wait_mic(True, 2)


if __name__ == "__main__":
    unittest.main()
