import io
import json
import os
import sys
import threading
import time
import traceback
import urllib.request
import urllib.error
from contextlib import redirect_stdout, redirect_stderr


def _probe_stream_url(url: str, headers: dict) -> bool:
    """Fast 1 KB probe to verify googlevideo/HLS URL returns HTTP 200/206 instead of 403."""
    if not url or not (url.startswith("http://") or url.startswith("https://")):
        return False
    is_hls = (".m3u8" in url) or ("manifest" in url)
    req_headers = {}
    if isinstance(headers, dict):
        for k, v in headers.items():
            if k and v:
                req_headers[str(k)] = str(v)
    if not is_hls:
        req_headers["Range"] = "bytes=0-1023"
    req = urllib.request.Request(url, headers=req_headers, method="GET")
    try:
        with urllib.request.urlopen(req, timeout=6) as resp:
            code = getattr(resp, "status", 200)
            return code in (200, 206)
    except urllib.error.HTTPError as he:
        return he.code in (200, 206)
    except Exception:
        return False


def _rank_audio_formats(info_dict):
    """Return candidate (url, headers, is_hls) tuples sorted: direct m4a -> direct audio -> HLS m3u8."""
    if not isinstance(info_dict, dict):
        return []
    base_headers = info_dict.get("http_headers") or {}
    fmts = info_dict.get("formats") or []
    scored = []
    seen = set()

    for f in fmts:
        if not isinstance(f, dict):
            continue
        u = f.get("url")
        if not u or u in seen:
            continue
        acodec = f.get("acodec")
        vcodec = f.get("vcodec")
        proto = (f.get("protocol") or "").lower()
        is_hls = ("m3u8" in proto) or (".m3u8" in u) or ("manifest" in u)
        # Skip video-only formats
        if acodec in (None, "none") and not is_hls:
            continue
        seen.add(u)
        hdrs = dict(base_headers)
        if isinstance(f.get("http_headers"), dict):
            hdrs.update(f["http_headers"])
        score = (
            1 if not is_hls else 0,
            1 if f.get("ext") == "m4a" else 0,
            1 if vcodec in (None, "none") else 0,
            float(f.get("abr") or f.get("tbr") or 0),
        )
        scored.append((score, u, hdrs, is_hls))

    # Also include top-level url if present
    top_u = info_dict.get("url")
    if top_u and top_u not in seen:
        is_hls = (".m3u8" in top_u) or ("manifest" in top_u)
        scored.append(((1 if not is_hls else 0, 1, 1, 128.0), top_u, dict(base_headers), is_hls))

    scored.sort(key=lambda x: x[0], reverse=True)
    return [(u, hdrs, is_hls) for _, u, hdrs, is_hls in scored]


def resolve_youtube_audio(query: str) -> str:
    """Resolve a YouTube URL or search query into a verified HTTP-200/206 playable audio URL using yt-dlp."""
    try:
        import yt_dlp
    except Exception as e:
        return json.dumps({"ok": False, "error": f"yt-dlp import failed: {e}"})

    q = (query or "").strip()
    if not q:
        return json.dumps({"ok": False, "error": "empty query"})

    is_url = q.startswith("http://") or q.startswith("https://")
    base_opts = {
        "format": "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/bestaudio/best",
        "noplaylist": True,
        "quiet": True,
        "no_warnings": True,
        "skip_download": True,
        "ignoreerrors": True,
        "socket_timeout": 12,
        "source_address": "0.0.0.0",
    }

    try:
        candidates = []
        if is_url:
            candidates.append({"url": q, "title": q})
        else:
            flat_opts = dict(base_opts, extract_flat="in_playlist")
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

        # v2.14.5: Drop broken android_vr override (403 since Aug 2026).
        # Try yt-dlp native 2026.12 defaults first (visionos + tv_samsung), then explicit fallbacks.
        client_profiles = [
            None,
            ["visionos", "ios_producer"],
            ["android", "tv_embedded"],
        ]
        last_err = "yt-dlp found video but all stream URLs returned HTTP 403"

        for idx, cand in enumerate(candidates[:3]):
            for profile in client_profiles:
                opts = dict(base_opts, extract_flat=False)
                if profile is not None:
                    opts["extractor_args"] = {"youtube": {"player_client": profile}}
                try:
                    with yt_dlp.YoutubeDL(opts) as ydl:
                        info = ydl.extract_info(cand["url"], download=False)
                except Exception as ex:
                    last_err = str(ex)
                    continue
                if isinstance(info, dict) and info.get("entries"):
                    valid = [e for e in info["entries"] if e]
                    info = valid[0] if valid else None
                if not isinstance(info, dict):
                    continue

                ranked = _rank_audio_formats(info)
                for stream_url, hdrs, is_hls in ranked[:5]:
                    if _probe_stream_url(stream_url, hdrs):
                        vid = info.get("id") or ""
                        webpage_url = info.get("webpage_url") or cand["url"]
                        title = info.get("title") or cand["title"] or q
                        ua = hdrs.get("User-Agent") or hdrs.get("user-agent") or ""
                        queue = [
                            {"title": c["title"], "url": c["url"]}
                            for c in candidates[idx + 1 : idx + 6]
                        ]
                        return json.dumps({
                            "ok": True,
                            "title": title,
                            "webpage_url": webpage_url,
                            "stream_url": stream_url,
                            "user_agent": ua,
                            "is_hls": is_hls,
                            "video_id": vid,
                            "duration": info.get("duration") or 0,
                            "queue": queue,
                        })

        return json.dumps({"ok": False, "error": last_err})
    except Exception as e:
        return json.dumps({"ok": False, "error": f"yt-dlp error: {e}"})


_SANDBOX_LOCK = threading.Lock()


def exec_sandbox(code: str, sandbox_dir: str, timeout_sec: float = 15.0) -> str:
    """Execute Python code inside Sophia's dedicated sandbox directory with a hard wall-clock deadline."""
    os.makedirs(sandbox_dir, exist_ok=True)
    stdout_buf = io.StringIO()
    stderr_buf = io.StringIO()
    ok = True
    err_msg = ""

    deadline = time.monotonic() + max(1.0, float(timeout_sec))

    def _trace_deadline(frame, event, arg):
        if time.monotonic() > deadline:
            raise TimeoutError(f"Sandbox execution timed out after {timeout_sec:.0f}s")
        return _trace_deadline

    with _SANDBOX_LOCK:
        prev_cwd = os.getcwd()
        prev_trace = sys.gettrace()
        try:
            os.chdir(sandbox_dir)
            env = {
                "__name__": "__main__",
                "SANDBOX_DIR": sandbox_dir,
            }
            with redirect_stdout(stdout_buf), redirect_stderr(stderr_buf):
                sys.settrace(_trace_deadline)
                try:
                    exec(compile(code, "<sophia_sandbox>", "exec"), env, env)
                finally:
                    sys.settrace(prev_trace)
        except Exception:
            ok = False
            err_msg = traceback.format_exc()
        finally:
            sys.settrace(prev_trace)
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
