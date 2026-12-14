"""本机静态 Web 入口。发布时也可以直接托管 public 目录。"""

import argparse
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
from urllib.parse import urlsplit


PUBLIC = Path(__file__).resolve().parent / "public"


class WebHandler(SimpleHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def end_headers(self):
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Content-Security-Policy", self.server.content_policy)
        super().end_headers()


class WebServer(ThreadingHTTPServer):
    # A cold page load requests the JS module graph in parallel across several sockets.
    request_queue_size = 64

    def __init__(self, port, public=PUBLIC):
        super().__init__(("127.0.0.1", port), partial(WebHandler, directory=public))
        self.public = public

    def configure(self):
        api = urlsplit(json.loads((self.public / "config.json").read_text(encoding="utf-8"))["apiBaseUrl"])
        connect = f" {api.scheme}://{api.netloc}" if api.netloc else ""
        self.content_policy = f"default-src 'self'; connect-src 'self'{connect}; base-uri 'none'; frame-ancestors 'none'"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=5173)
    args = parser.parse_args()
    with WebServer(args.port) as server:
        server.configure()
        print(f"DogOHarness Web  http://127.0.0.1:{server.server_port}", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
