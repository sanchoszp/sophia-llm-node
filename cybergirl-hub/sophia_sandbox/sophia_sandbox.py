#!/usr/bin/env python3
"""
Sophia Armbian TV-Box Sandbox Daemon v3 (Amlogic S905W / Debian 13 Trixie ARM64)
Zero external dependencies (Python 3 stdlib only, ~12 MB RAM).
Features:
- Isolated venv (/opt/sophia-sandbox/venv) + safe pip installs (POST /exec/pip) + auto-pip on ModuleNotFoundError
- Voyager-style persistent Skill Library (/opt/sophia-sandbox/work/skills/*.py) automatically on PYTHONPATH
- Persistent data dir (SOPHIA_DATA_DIR=/opt/sophia-sandbox/work/data) for logs/measurements across runs
- GET /health, GET /files, GET /skills, POST /skills/run, POST /exec/python, POST /exec/shell, POST /exec/pip
"""

import json
import os
import re
import resource
import shlex
import shutil
import socket
import subprocess
import time
from datetime import datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HOST = os.environ.get("SANDBOX_HOST", "0.0.0.0")
PORT = int(os.environ.get("SANDBOX_PORT", "8790"))
TOKEN = os.environ.get("SANDBOX_TOKEN", "").strip()
WORK_DIR = Path(os.environ.get("SANDBOX_WORK_DIR", "/opt/sophia-sandbox/work"))
VENV_DIR = Path(os.environ.get("SANDBOX_VENV_DIR", "/opt/sophia-sandbox/venv"))
SKILLS_DIR = WORK_DIR / "skills"
DATA_DIR = WORK_DIR / "data"
MANIFEST_FILE = SKILLS_DIR / "manifest.json"

for d in (WORK_DIR, SKILLS_DIR, DATA_DIR):
    d.mkdir(parents=True, exist_ok=True)

VENV_PYTHON = VENV_DIR / "bin" / "python3"
VENV_PIP = VENV_DIR / "bin" / "pip"
MIN_FREE_MB_FOR_PIP = 350
MAX_SKILLS = 40

BLOCKED_SHELL_PATTERNS = [
    "rm -rf /",
    "rm -fr /",
    "mkfs",
    "dd if=",
    ":(){",
    "shutdown",
    "reboot",
    "poweroff",
    "halt",
    "init 0",
    "init 6",
    "> /dev/sd",
    "> /dev/mmcblk",
]

BLOCKED_PIP_PACKAGES = {
    "torch",
    "torchvision",
    "torchaudio",
    "tensorflow",
    "jax",
    "jaxlib",
    "opencv-python",
    "opencv-contrib-python",
    "transformers",
    "diffusers",
    "vllm",
    "llama-cpp-python",
}

IMPORT_TO_PIP_MAP = {
    "bs4": "beautifulsoup4",
    "yaml": "PyYAML",
    "PIL": "Pillow",
    "dotenv": "python-dotenv",
    "dateutil": "python-dateutil",
    "Crypto": "pycryptodome",
    "dns": "dnspython",
    "psutil": "psutil",
    "requests": "requests",
    "sympy": "sympy",
    "httpx": "httpx",
    "feedparser": "feedparser",
}

PKG_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.\-\[\]>=<,!~]{0,60}$")
SKILL_RE = re.compile(r"^[a-z0-9][a-z0-9_]{1,40}$")
MOD_NOT_FOUND_RE = re.compile(r"ModuleNotFoundError:\s+No module named ['\"]([A-Za-z0-9_]+)")


def active_python() -> str:
    return str(VENV_PYTHON) if VENV_PYTHON.exists() else "python3"


def child_env() -> dict:
    env = os.environ.copy()
    prev_pp = env.get("PYTHONPATH", "")
    env["PYTHONPATH"] = f"{SKILLS_DIR}:{WORK_DIR}" + (f":{prev_pp}" if prev_pp else "")
    env["SOPHIA_DATA_DIR"] = str(DATA_DIR)
    env["SOPHIA_SKILLS_DIR"] = str(SKILLS_DIR)
    return env


def sanitize_skill_name(raw: str) -> str:
    s = re.sub(r"[^a-z0-9_]+", "_", raw.lower().strip()).strip("_")
    s = re.sub(r"_+", "_", s)[:36]
    if not s or not s[0].isalpha():
        s = "skill_" + (s or "auto")
    return s


def load_manifest() -> dict:
    try:
        if MANIFEST_FILE.exists():
            return json.loads(MANIFEST_FILE.read_text(encoding="utf-8"))
    except Exception:
        pass
    return {}


def save_manifest(m: dict):
    try:
        MANIFEST_FILE.write_text(json.dumps(m, ensure_ascii=False, indent=2), encoding="utf-8")
    except Exception:
        pass


def _clean_desc(desc: str, limit: int = 320) -> str:
    s = " ".join((desc or "").split())
    if len(s) <= limit:
        return s
    cut = s[:limit].rsplit(" ", 1)[0].rstrip(".,;:- ")
    return (cut or s[:limit]) + "…"


def save_skill_file(name: str, code: str, desc: str) -> str:
    safe = sanitize_skill_name(name)
    target = SKILLS_DIR / f"{safe}.py"
    clean_d = _clean_desc(desc, 320)
    header = f"# SOPHIA SKILL: {safe}\n# DESC: {clean_d}\n"
    if not code.startswith("# SOPHIA SKILL:"):
        content = header + code + "\n"
    else:
        content = code
    target.write_text(content, encoding="utf-8")

    m = load_manifest()
    m[safe] = {
        "name": safe,
        "desc": clean_d,
        "updated": datetime.now().strftime("%Y-%m-%d %H:%M"),
        "file": f"{safe}.py",
    }
    # Cap at MAX_SKILLS oldest-first
    if len(m) > MAX_SKILLS:
        oldest = sorted(m.items(), key=lambda kv: kv[1].get("updated", ""))[: len(m) - MAX_SKILLS]
        for k, _ in oldest:
            m.pop(k, None)
            try:
                (SKILLS_DIR / f"{k}.py").unlink(missing_ok=True)
            except Exception:
                pass
    save_manifest(m)
    return safe


def list_skills() -> list:
    m = load_manifest()
    out = []
    for p in sorted(SKILLS_DIR.glob("*.py")):
        name = p.stem
        info = m.get(name, {})
        desc = info.get("desc", "")
        if not desc:
            try:
                for line in p.read_text(encoding="utf-8", errors="replace").splitlines()[:5]:
                    if line.startswith("# DESC:"):
                        desc = line.split(":", 1)[1].strip()
                        break
            except Exception:
                pass
        out.append(
            {
                "name": name,
                "desc": desc or "Python skill",
                "updated": info.get("updated", ""),
            }
        )
    return out


def read_cpu_temp():
    for p in (
        "/sys/class/thermal/thermal_zone0/temp",
        "/sys/class/thermal/thermal_zone1/temp",
    ):
        try:
            raw = Path(p).read_text().strip()
            val = float(raw)
            return round(val / 1000.0 if val > 200 else val, 1)
        except Exception:
            pass
    return None


def read_ram_used_pct():
    try:
        mem = {}
        for line in Path("/proc/meminfo").read_text().splitlines():
            parts = line.split()
            if len(parts) >= 2:
                mem[parts[0].rstrip(":")] = int(parts[1])
        total = mem.get("MemTotal", 0)
        avail = mem.get("MemAvailable", mem.get("MemFree", 0))
        if total > 0:
            return round((total - avail) * 100.0 / total, 1)
    except Exception:
        pass
    return None


def read_uptime_min():
    try:
        secs = float(Path("/proc/uptime").read_text().split()[0])
        return int(secs // 60)
    except Exception:
        return 0


def set_child_limits():
    try:
        limit_bytes = 384 * 1024 * 1024
        resource.setrlimit(resource.RLIMIT_AS, (limit_bytes, limit_bytes))
    except Exception:
        pass
    try:
        resource.setrlimit(resource.RLIMIT_CPU, (25, 25))
    except Exception:
        pass


def pip_install_packages(pkgs):
    if not VENV_PIP.exists():
        return False, "venv pip not initialized (re-run install_tvbox.sh)"
    usage = shutil.disk_usage(str(WORK_DIR))
    free_mb = usage.free // (1024 * 1024)
    if free_mb < MIN_FREE_MB_FOR_PIP:
        return False, f"low disk space: {free_mb} MB free (need >= {MIN_FREE_MB_FOR_PIP} MB)"

    clean_pkgs = []
    for raw in pkgs:
        name = str(raw).strip()
        if not name or not PKG_RE.match(name):
            return False, f"invalid package spec: {name}"
        base = re.split(r"[>=<\[!~]", name)[0].lower()
        if base in BLOCKED_PIP_PACKAGES:
            return False, f"package '{base}' blocked on 801MB TV-Box"
        clean_pkgs.append(name)

    if not clean_pkgs:
        return False, "no packages specified"

    try:
        proc = subprocess.run(
            [
                str(VENV_PIP),
                "install",
                "--no-cache-dir",
                "--prefer-binary",
                "--timeout",
                "30",
                *clean_pkgs,
            ],
            cwd=str(WORK_DIR),
            capture_output=True,
            text=True,
            timeout=120,
        )
        out = (proc.stdout + "\n" + proc.stderr).strip()
        return proc.returncode == 0, out[-2500:]
    except subprocess.TimeoutExpired:
        return False, "pip install timed out (120s)"
    except Exception as e:
        return False, str(e)


class SandboxHandler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        print(f"[sophia-sandbox] {self.address_string()} - {fmt % args}", flush=True)

    def _send_json(self, code: int, obj: dict):
        data = json.dumps(obj, ensure_ascii=False).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def _check_auth(self) -> bool:
        if not TOKEN:
            return True
        got = self.headers.get("X-Sandbox-Token", "").strip()
        if got != TOKEN:
            self._send_json(401, {"ok": False, "error": "unauthorized"})
            return False
        return True

    def _read_json(self):
        length = int(self.headers.get("Content-Length", "0"))
        if length <= 0 or length > 256 * 1024:
            return {}
        raw = self.rfile.read(length)
        return json.loads(raw.decode("utf-8", errors="replace"))

    def do_GET(self):
        if not self._check_auth():
            return
        if self.path == "/health":
            usage = shutil.disk_usage(str(WORK_DIR))
            self._send_json(
                200,
                {
                    "ok": True,
                    "hostname": socket.gethostname(),
                    "cpu_temp_c": read_cpu_temp(),
                    "ram_used_pct": read_ram_used_pct(),
                    "disk_free_mb": usage.free // (1024 * 1024),
                    "uptime_min": read_uptime_min(),
                    "work_dir": str(WORK_DIR),
                    "venv_ready": VENV_PIP.exists(),
                    "skills_count": len(list(SKILLS_DIR.glob("*.py"))),
                },
            )
            return
        if self.path == "/skills":
            self._send_json(200, {"ok": True, "skills": list_skills()})
            return
        if self.path == "/files":
            files = sorted(p.name for p in WORK_DIR.iterdir() if p.is_file())[:100]
            self._send_json(200, {"ok": True, "files": files})
            return
        self._send_json(404, {"ok": False, "error": "not found"})

    def do_POST(self):
        if not self._check_auth():
            return
        try:
            body = self._read_json()
        except Exception as e:
            self._send_json(400, {"ok": False, "error": f"bad json: {e}"})
            return

        timeout = max(1, min(int(body.get("timeout", 15)), 30))

        if self.path == "/exec/pip":
            pkgs = body.get("packages")
            if isinstance(pkgs, str):
                pkgs = pkgs.split()
            elif not isinstance(pkgs, list):
                one = str(body.get("package", "")).strip()
                pkgs = one.split() if one else []
            t0 = time.monotonic()
            ok, msg = pip_install_packages(pkgs)
            ms = int((time.monotonic() - t0) * 1000)
            self._send_json(
                200,
                {
                    "ok": ok,
                    "exit_code": 0 if ok else 1,
                    "stdout": msg if ok else "",
                    "stderr": "" if ok else msg,
                    "duration_ms": ms,
                },
            )
            return

        if self.path == "/skills/run":
            name = sanitize_skill_name(str(body.get("name", "")))
            script = SKILLS_DIR / f"{name}.py"
            if not script.exists():
                self._send_json(404, {"ok": False, "error": f"skill '{name}' not found"})
                return
            args_raw = body.get("args", "")
            extra_args = args_raw if isinstance(args_raw, list) else (shlex.split(str(args_raw)) if str(args_raw).strip() else [])
            t0 = time.monotonic()
            try:
                proc = subprocess.run(
                    [active_python(), str(script), *[str(a) for a in extra_args]],
                    cwd=str(WORK_DIR),
                    env=child_env(),
                    capture_output=True,
                    text=True,
                    timeout=timeout,
                    preexec_fn=set_child_limits,
                )
                ms = int((time.monotonic() - t0) * 1000)
                self._send_json(
                    200,
                    {
                        "ok": proc.returncode == 0,
                        "exit_code": proc.returncode,
                        "stdout": proc.stdout[:8000],
                        "stderr": proc.stderr[:4000],
                        "duration_ms": ms,
                    },
                )
            except subprocess.TimeoutExpired:
                self._send_json(
                    200,
                    {
                        "ok": False,
                        "exit_code": 124,
                        "stdout": "",
                        "stderr": f"timeout after {timeout}s",
                        "duration_ms": timeout * 1000,
                    },
                )
            return

        if self.path == "/exec/python":
            code = str(body.get("code", "")).strip()
            auto_pip = bool(body.get("auto_pip", True))
            save_as = str(body.get("save_as", "")).strip()
            desc = str(body.get("description", "")).strip()
            if not code:
                self._send_json(400, {"ok": False, "error": "empty code"})
                return
            script_path = WORK_DIR / "_run_tmp.py"
            script_path.write_text(code, encoding="utf-8")
            t0 = time.monotonic()
            auto_installed = ""
            saved_skill = ""

            def run_once():
                return subprocess.run(
                    [active_python(), str(script_path)],
                    cwd=str(WORK_DIR),
                    env=child_env(),
                    capture_output=True,
                    text=True,
                    timeout=timeout,
                    preexec_fn=set_child_limits,
                )

            try:
                proc = run_once()
                if proc.returncode != 0 and auto_pip and VENV_PIP.exists():
                    m = MOD_NOT_FOUND_RE.search(proc.stderr or "")
                    if m:
                        mod = m.group(1)
                        pip_pkg = IMPORT_TO_PIP_MAP.get(mod, mod)
                        ok_pip, _ = pip_install_packages([pip_pkg])
                        if ok_pip:
                            auto_installed = pip_pkg
                            proc = run_once()
                if proc.returncode == 0 and save_as:
                    saved_skill = save_skill_file(save_as, code, desc or save_as)
                ms = int((time.monotonic() - t0) * 1000)
                self._send_json(
                    200,
                    {
                        "ok": proc.returncode == 0,
                        "exit_code": proc.returncode,
                        "stdout": proc.stdout[:8000],
                        "stderr": proc.stderr[:4000],
                        "auto_installed": auto_installed,
                        "saved_skill": saved_skill,
                        "duration_ms": ms,
                    },
                )
            except subprocess.TimeoutExpired:
                self._send_json(
                    200,
                    {
                        "ok": False,
                        "exit_code": 124,
                        "stdout": "",
                        "stderr": f"timeout after {timeout}s",
                        "auto_installed": auto_installed,
                        "saved_skill": "",
                        "duration_ms": timeout * 1000,
                    },
                )
            return

        if self.path == "/exec/shell":
            cmd = str(body.get("cmd", "")).strip()
            if not cmd:
                self._send_json(400, {"ok": False, "error": "empty cmd"})
                return
            low = cmd.lower()
            for bad in BLOCKED_SHELL_PATTERNS:
                if bad in low:
                    self._send_json(403, {"ok": False, "error": f"blocked pattern: {bad}"})
                    return
            t0 = time.monotonic()
            try:
                proc = subprocess.run(
                    ["/bin/bash", "-lc", cmd],
                    cwd=str(WORK_DIR),
                    env=child_env(),
                    capture_output=True,
                    text=True,
                    timeout=timeout,
                    preexec_fn=set_child_limits,
                )
                ms = int((time.monotonic() - t0) * 1000)
                self._send_json(
                    200,
                    {
                        "ok": proc.returncode == 0,
                        "exit_code": proc.returncode,
                        "stdout": proc.stdout[:8000],
                        "stderr": proc.stderr[:4000],
                        "duration_ms": ms,
                    },
                )
            except subprocess.TimeoutExpired:
                self._send_json(
                    200,
                    {
                        "ok": False,
                        "exit_code": 124,
                        "stdout": "",
                        "stderr": f"timeout after {timeout}s",
                        "duration_ms": timeout * 1000,
                    },
                )
            return

        self._send_json(404, {"ok": False, "error": "not found"})


if __name__ == "__main__":
    print(
        f"[sophia-sandbox] v3 listening on http://{HOST}:{PORT} (python={active_python()}, skills={SKILLS_DIR})",
        flush=True,
    )
    srv = ThreadingHTTPServer((HOST, PORT), SandboxHandler)
    srv.serve_forever()
