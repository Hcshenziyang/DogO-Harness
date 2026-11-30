"""本机静态 Web 入口。发布时也可以直接托管 public 目录。"""

import argparse
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
from urllib.parse import urlsplit


PUBLIC = Path(__file__).resolve().parent / "public"


class WebHandler(SimpleHTTPRequestHandler):
    def end_headers(self):
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Content-Security-Policy", self.server.content_policy)
        super().end_headers()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=5173)
    args = parser.parse_args()
    api = urlsplit(json.loads((PUBLIC / "config.json").read_text(encoding="utf-8"))["apiBaseUrl"])
    connect = f" {api.scheme}://{api.netloc}" if api.netloc else ""
    with ThreadingHTTPServer(("127.0.0.1", args.port), partial(WebHandler, directory=PUBLIC)) as server:
        server.content_policy = f"default-src 'self'; connect-src 'self'{connect}; base-uri 'none'; frame-ancestors 'none'"
        print(f"DogOHarness Web  http://127.0.0.1:{server.server_port}", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
