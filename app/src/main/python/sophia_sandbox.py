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
    common_opts = {
        "format": "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/bestaudio/best",
        "noplaylist": True,
        "quiet": True,
        "no_warnings": True,
        "skip_download": True,
        "ignoreerrors": True,
        "socket_timeout": 12,
        "extractor_args": {
            "youtube": {
                "player_client": ["android_vr", "ios", "android", "web"],
            }
        },
    }

    def pick_audio_url(info_dict):
        if not isinstance(info_dict, dict):
            return None
        u = info_dict.get("url")
        if u:
            return u
        fmts = info_dict.get("formats") or []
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
        return audio_fmts[0]["url"] if audio_fmts else None

    try:
        candidates = []
        if is_url:
            candidates.append({"url": q, "title": q})
        else:
            # Fast flat search first (avoids 25s timeout from resolving 5 full streams!)
            flat_opts = dict(common_opts, extract_flat="in_playlist")
            with yt_dlp.YoutubeDL(flat_opts) as ydl:
                search_info = ydl.extract_info(f"ytsearch6:{q}", download=False)
            entries = (search_info or {}).get("entries") or []
            for e in entries:
                if not isinstance(e, dict):
                    continue
                vid = e.get("id") or ""
                eu = e.get("webpage_url") or e.get("url") or (
                    f"https://www.youtube.com/watch?v={vid}" if vid else None
                )
                if eu and not eu.startswith("http"):
                    eu = f"https://www.youtube.com/watch?v={eu}"
                if eu:
                    candidates.append({"url": eu, "title": e.get("title") or eu})

        if not candidates:
            return json.dumps({"ok": False, "error": f"Ничего не найдено по запросу: {q}"})

        full_opts = dict(common_opts, extract_flat=False)
        last_err = "yt-dlp found video but no playable audio URL"
        with yt_dlp.YoutubeDL(full_opts) as ydl:
            for idx, cand in enumerate(candidates[:3]):
                try:
                    info = ydl.extract_info(cand["url"], download=False)
                except Exception as ex:
                    last_err = str(ex)
                    continue
                if isinstance(info, dict) and info.get("entries"):
                    valid = [e for e in info["entries"] if e]
                    info = valid[0] if valid else None
                stream_url = pick_audio_url(info)
                if stream_url:
                    vid = (info or {}).get("id") or ""
                    webpage_url = (info or {}).get("webpage_url") or cand["url"]
                    title = (info or {}).get("title") or cand["title"] or q
                    queue = [
                        {"title": c["title"], "url": c["url"]}
                        for c in candidates[idx + 1 : idx + 6]
                    ]
                    return json.dumps({
                        "ok": True,
                        "title": title,
                        "webpage_url": webpage_url,
                        "stream_url": stream_url,
                        "video_id": vid,
                        "duration": (info or {}).get("duration") or 0,
                        "queue": queue,
                    })

        return json.dumps({"ok": False, "error": last_err})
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
