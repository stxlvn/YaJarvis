"""Build the two optional Android plugin ZIPs from pinned upstream sources."""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
import zipfile

HERE = Path(__file__).resolve().parent
TARGET = "aarch64-unknown-linux-musl"
UPSTREAM = {
    "spotify": ("n3d27/yajarvis-spotify", "6b47b3b3daf6cbb6f12527e9d15af06e0565e58a"),
    "vkpymusic": ("Moby812/yajarvis-plugin-vkpymusic", "d1d6ee373ea7018f55af352a3916b15b0bf4c946"),
}
MODULE = "libasound_module_pcm_jarvis.so"
SOUND_URL = "https://github.com/Horohi/soloist-station-lite/releases/download/v1.6.4/soloist-station-lite.tar.gz"
SOUND_SHA = "f464519d55780e5dc41d5d44fef9f1566ee1ca2c9b39a00e1325ea1066732baf"
VK_URL = "https://github.com/Moby812/yajarvis-plugin-vkpymusic/releases/download/v2.4.0/jarvis-plugin-arm64.zip"
VK_SHA = "55d190a1204e77746b5999cb4ddd296176f89c8dd897ca349f52df5ccac06499"


def checked(data, expected):
    if hashlib.sha256(data).hexdigest() != expected:
        raise ValueError("Unexpected dependency checksum")
    return data


def fetch(url, expected):
    with urllib.request.urlopen(url, timeout=90) as response:
        return checked(response.read(32 << 20), expected)


def prepare(work, name, local=None):
    repo, rev = UPSTREAM[name]
    src = work / name
    # Always work in a new directory. No edits to existing clones.
    if src.exists():
        raise FileExistsError(src)
    subprocess.run(["git", "clone", "--no-checkout", str(local or f"https://github.com/{repo}.git"), src], check=True)
    subprocess.run(["git", "-c", "core.autocrlf=false", "checkout", "--detach", rev], cwd=src, check=True)
    subprocess.run(["git", "-c", "core.autocrlf=false", "apply", "--index", HERE / f"{name}.patch"], cwd=src, check=True)
    if name == "vkpymusic":
        shutil.copyfile(HERE / "vkpymusic.lock", src / "Cargo.lock")
    return src


def arm64(data):
    if data[:6] != b"\x7fELF\x02\x01" or data[18:20] != b"\xb7\0":
        raise ValueError("Expected AArch64 ELF")
    return data


def build_sink(src, headers, bundle, zig):
    # Link only to ALSA. The player itself is downloaded by the user on the speaker.
    with tarfile.open(fileobj=io.BytesIO(checked(bundle, SOUND_SHA)), mode="r:gz") as archive:
        lib = src / "libasound.so.2"
        lib.write_bytes(arm64(archive.extractfile("./lib64/libasound.so.2").read()))
    out = src / MODULE
    subprocess.run([zig, "cc", "-target", "aarch64-linux-gnu.2.34", "-Wall", "-Wextra", "-Werror",
                    "-fPIC", "-DPIC", "-shared", "-Oz", "-s", "-I", headers,
                    src / "extras/android/sink.c", "-Wl,--allow-shlib-undefined", lib, "-o", out], check=True)
    return arm64(out.read_bytes())


def package(src, out, *, sound=None, vk=None, target=None):
    manifest = json.loads((src / "plugin.json").read_bytes())
    name, main = manifest["id"], manifest["main"]
    if manifest["arch"] != "arm64" or name not in UPSTREAM:
        raise ValueError("Wrong manifest")
    binary = arm64(((target or src / "target") / TARGET / "release" / main).read_bytes())
    files = {"plugin.json": (src / "plugin.json").read_bytes().replace(b"\r\n", b"\n"), main: binary, "LICENSE": (src / "LICENSE").read_bytes()}
    if name == "spotify":
        files[MODULE] = arm64(sound)
    else:
        with zipfile.ZipFile(io.BytesIO(checked(vk, VK_SHA))) as z:
            files.update({f: z.read(f) for f in ("cacert.pem", "curl-impersonate", "icon.svg")})
            arm64(files["curl-impersonate"])
    folder = out / name
    folder.mkdir(exist_ok=True, parents=True)
    path = folder / "jarvis-plugin-arm64.zip"
    with zipfile.ZipFile(path, "w") as archive:
        for f, data in sorted(files.items()):
            item = zipfile.ZipInfo(f)
            item.create_system = 3
            item.external_attr = (0o100755 if f in (main, "curl-impersonate") else 0o100644) << 16
            archive.writestr(item, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
    with zipfile.ZipFile(path) as archive:
        if archive.testzip() or any(archive.read(k) != v for k, v in files.items()):
            raise ValueError("Plugin ZIP failed to verify")
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    (folder / "SHA256SUMS").write_bytes(f"{digest}  {path.name}\n".encode())
    print(name, manifest["version"], digest, path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=Path("build/release/music-max32.2"))
    parser.add_argument("--alsa-headers", required=True, type=Path, help="directory containing alsa/asoundlib.h")
    args = parser.parse_args()
    zig = os.environ.get("ZIG", "zig")
    env = dict(os.environ, CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="rust-lld")
    with tempfile.TemporaryDirectory(prefix="yajarvis-build-") as root:
        target = Path(os.environ.get("CARGO_TARGET_DIR", Path(root) / "target")).resolve()
        env["CARGO_TARGET_DIR"] = str(target)
        env["ZIG"] = zig
        # cc-rs adds Clang's Rust triple. Zig expects aarch64-linux-musl instead.
        for tool in ("cc", "ar"):
            wrapper = Path(root) / (tool + (".cmd" if os.name == "nt" else ""))
            if os.name == "nt":
                script = f'@echo off\n"{sys.executable}" "{Path(__file__).resolve()}" {tool} %*\n'
            else:
                import shlex
                command = shlex.join([sys.executable, str(Path(__file__).resolve()), tool])
                script = f'#!/bin/sh\nexec {command} "$@"\n'
            wrapper.write_text(script, encoding="utf-8")
            wrapper.chmod(0o755)
            key = f"{tool.upper()}_aarch64_unknown_linux_musl"
            env.pop(key.upper(), None)
            env[key] = str(wrapper)
        for name in UPSTREAM:
            src = prepare(Path(root), name)
            # Keep local build paths out of the installation archives.
            remap = [f"--remap-path-prefix={src}=/src", f"--remap-path-prefix={Path.home()}=/home"]
            flags = os.environ.get("CARGO_ENCODED_RUSTFLAGS", "")
            env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join([s for s in [flags, *remap] if s])
            subprocess.run(["cargo", "build", "--release", "--locked", "--target", TARGET, "-j2"], env=env, cwd=src, check=True)
            if name == "spotify":
                module = build_sink(src, args.alsa_headers, fetch(SOUND_URL, SOUND_SHA), zig)
                package(src, args.out, sound=module, target=target)
            else:
                package(src, args.out, vk=fetch(VK_URL, VK_SHA), target=target)


if __name__ == "__main__":
    if sys.argv[1:2] in (["cc"], ["ar"]):
        flags = [a for a in sys.argv[2:] if not a.startswith("--target=")]
        if sys.argv[1] == "cc":
            flags = ["-target", "aarch64-linux-musl", "-fno-sanitize=undefined", *flags]
        sys.exit(subprocess.call([os.environ["ZIG"], sys.argv[1], *flags]))
    main()
