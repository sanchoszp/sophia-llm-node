import io
import json
import os
import traceback
from contextlib import redirect_stdout, redirect_stderr


def resolve_youtube_audio(query: str) -> str:
    """Resolve a YouTube URL or search query into a direct playable audio URL using real yt-dlp."""
    try:
        import yt_dlp
    except Exception as e:
        return json.dumps({"ok": False, "error": f"yt-dlp import failed: {e}"})

    q = (query or "").strip()
    if not q:
        return json.dumps({"ok": False, "error": "empty query"})

    is_url = q.startswith("http://") or q.startswith("https://")
    target = q if is_url else f"ytsearch5:{q}"

    ydl_opts = {
        "format": "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/bestaudio/best",
        "noplaylist": True,
        "quiet": True,
        "no_warnings": True,
        "skip_download": True,
        "extract_flat": False,
        "socket_timeout": 15,
    }

    try:
        with yt_dlp.YoutubeDL(ydl_opts) as ydl:
            info = ydl.extract_info(target, download=False)
            if not info:
                return json.dumps({"ok": False, "error": "yt-dlp returned empty info"})

            entries = info.get("entries") if isinstance(info, dict) else None
            queue = []
            if entries is not None:
                valid = [e for e in entries if e]
                if not valid:
                    return json.dumps({"ok": False, "error": f"Ничего не найдено по запросу: {q}"})
                first = valid[0]
                for e in valid[1:5]:
                    eu = e.get("webpage_url") or (
                        f"https://www.youtube.com/watch?v={e['id']}" if e.get("id") else None
                    )
                    if eu:
                        queue.append({"title": e.get("title") or eu, "url": eu})
            else:
                first = info

            stream_url = first.get("url")
            if not stream_url:
                # Fallback: scan formats for best audio-only stream
                fmts = first.get("formats") or []
                audio_fmts = [
                    f for f in fmts
                    if f.get("url") and f.get("acodec") not in (None, "none")
                ]
                audio_fmts.sort(
                    key=lambda f: (
                        1 if f.get("ext") == "m4a" else 0,
                        1 if f.get("vcodec") in (None, "none") else 0,
                        f.get("abr") or f.get("tbr") or 0,
                    ),
                    reverse=True,
                )
                if audio_fmts:
                    stream_url = audio_fmts[0]["url"]

            if not stream_url:
                return json.dumps({"ok": False, "error": "yt-dlp found video but no playable audio URL"})

            vid = first.get("id") or ""
            webpage_url = first.get("webpage_url") or (
                f"https://www.youtube.com/watch?v={vid}" if vid else q
            )
            title = first.get("title") or q
            return json.dumps({
                "ok": True,
                "title": title,
                "webpage_url": webpage_url,
                "stream_url": stream_url,
                "video_id": vid,
                "duration": first.get("duration") or 0,
                "queue": queue,
            })
    except Exception as e:
        return json.dumps({"ok": False, "error": f"yt-dlp error: {e}"})


def exec_sandbox(code: str, sandbox_dir: str) -> str:
    """Execute Python code inside Sophia's dedicated sandbox directory and capture stdout/stderr."""
    os.makedirs(sandbox_dir, exist_ok=True)
    prev_cwd = os.getcwd()
    stdout_buf = io.StringIO()
    stderr_buf = io.StringIO()
    ok = True
    err_msg = ""

    try:
        os.chdir(sandbox_dir)
        env = {
            "__name__": "__main__",
            "SANDBOX_DIR": sandbox_dir,
        }
        with redirect_stdout(stdout_buf), redirect_stderr(stderr_buf):
            exec(compile(code, "<sophia_sandbox>", "exec"), env, env)
    except Exception:
        ok = False
        err_msg = traceback.format_exc()
    finally:
        try:
            os.chdir(prev_cwd)
        except Exception:
            pass

    try:
        files = sorted(
            f for f in os.listdir(sandbox_dir)
            if os.path.isfile(os.path.join(sandbox_dir, f))
        )[:100]
    except Exception:
        files = []

    return json.dumps({
        "ok": ok,
        "stdout": stdout_buf.getvalue()[:32768],
        "stderr": stderr_buf.getvalue()[:16384],
        "error": err_msg[:8192],
        "sandbox_dir": sandbox_dir,
        "files": files,
    })
