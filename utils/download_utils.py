import os
import time
import logging
import requests
from pathlib import Path
from typing import Optional

logger = logging.getLogger(__name__)


def download_file(
    url: str,
    dest: str,
    retries: int = 3,
    timeout: int = 30,
    expected_size: Optional[int] = None,
) -> Path:
    dest = Path(dest)
    dest.parent.mkdir(parents=True, exist_ok=True)
    tmp = dest.with_suffix(dest.suffix + ".tmp")

    for attempt in range(retries):
        try:
            logger.info(f"Downloading {url} → {dest.name} (attempt {attempt+1}/{retries})")
            resp = requests.get(url, stream=True, timeout=timeout)
            resp.raise_for_status()

            total = int(resp.headers.get("content-length", 0))
            downloaded = 0
            last_activity = time.time()

            with open(tmp, "wb") as f:
                for chunk in resp.iter_content(chunk_size=65536):
                    if not chunk:
                        continue
                    f.write(chunk)
                    downloaded += len(chunk)
                    if time.time() - last_activity > 30:
                        raise RuntimeError(f"Download stalled at {downloaded}/{total} bytes")
                    if downloaded % (1024 * 1024) < 65536:
                        last_activity = time.time()

            if expected_size and downloaded < expected_size * 0.9:
                raise RuntimeError(f"Download too small: {downloaded} < {expected_size * 0.9}")

            tmp.rename(dest)
            logger.info(f"Downloaded {dest.name} ({downloaded} bytes)")
            return dest

        except (requests.RequestException, OSError, RuntimeError) as e:
            logger.warning(f"Download attempt {attempt+1} failed: {e}")
            if attempt < retries - 1:
                sleep = min(30, 2 ** attempt)
                time.sleep(sleep)
            else:
                raise
    return dest


def check_disk_space(path: str, required_bytes: int) -> bool:
    try:
        usage = os.statvfs(path) if hasattr(os, "statvfs") else None
        if usage:
            return usage.f_frsize * usage.f_bavail >= required_bytes
        return True
    except Exception:
        return True
