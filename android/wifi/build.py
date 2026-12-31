"""Rebuild MaxWifi.dex with JDK 21 and D8 8.7.18. No Android SDK required."""
from pathlib import Path
import hashlib
import subprocess
import sys
import tempfile

base = Path(__file__).resolve().parent
r8 = Path(sys.argv[1]).resolve()
if hashlib.sha256(r8.read_bytes()).hexdigest() != '58366f77067207c39a17d469de7b05701d2877212a9c55201bcb0af43e59e903':
    raise SystemExit('Expected com.android.tools:r8:8.7.18 from Google Maven')
with tempfile.TemporaryDirectory() as work:
    subprocess.run(['javac', '-encoding', 'UTF-8', '--release', '8', '-g:none',
                    '-d', work, base / 'MaxWifi.java'], check=True)
    subprocess.run(['java', '-cp', r8, 'com.android.tools.r8.D8', '--release',
                    '--min-api', '28', '--output', '.', 'MaxWifi.class'], cwd=work, check=True)
    data = (Path(work) / 'classes.dex').read_bytes()
    if not data.startswith(b'dex\n'):
        raise SystemExit('Invalid DEX')
    (base / 'MaxWifi.dex').write_bytes(data)
