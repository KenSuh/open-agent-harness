# 테스트 공용 도우미 — 임시 폴더 생성과 외부 네트워크 차단을 제공한다.
from __future__ import annotations

import pathlib
import shutil
import socket
import tempfile
import unittest
import urllib.parse
import urllib.request


def make_tmp_dir(test: unittest.TestCase) -> pathlib.Path:
    """A fresh temporary folder that is removed when the test ends."""
    path = pathlib.Path(tempfile.mkdtemp(prefix="oah-test-")).resolve()
    test.addCleanup(shutil.rmtree, path, True)
    return path


class RealNetworkRequest(BaseException):
    """A test reached for the real network."""


_BLOCKED = False
LOOPBACK = ("127.0.0.1", "::1", "localhost")


def block_network() -> None:
    """Keep every test offline: a request to any host but this machine raises RealNetworkRequest."""
    global _BLOCKED
    if _BLOCKED:
        return
    _BLOCKED = True
    real_open = urllib.request.OpenerDirector.open

    def open_loopback_only(self, fullurl, data=None, timeout=socket._GLOBAL_DEFAULT_TIMEOUT):
        url = fullurl.full_url if isinstance(fullurl, urllib.request.Request) else fullurl
        host = urllib.parse.urlsplit(url).hostname
        if host not in LOOPBACK:
            raise RealNetworkRequest(f"a test tried to reach {host}")
        return real_open(self, fullurl, data, timeout)

    urllib.request.OpenerDirector.open = open_loopback_only
