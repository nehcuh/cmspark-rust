"""Loopback-only fixture for the native installed meeting minutes UI.
--sample A writes 701 lines of synthetic transcript to stdout and exits.
--fail-on counts only matching minutes requests. Use --fail-on 2,6 for
an invalid citation on the second request of each run in A/B -> B/C -> A/B.
This process neither opens files nor connects to any other service.
"""
import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import re
import sys
from urllib.parse import urlsplit

def transcript(tag):
    for n in range(1, 702):
        section = (n - 1) // 350 + 1
        minute, second = divmod(n-1, 60)
        yield f"[00:{minute:02d}:{second:02d}.000] M27{tag}S{section}L{n:03d} 本次会议确认第{section}项。"

def digest(value):
    if not value:
        return "-"
    raw = json.dumps(value, ensure_ascii=False, sort_keys=True).encode("utf-8")
    return hashlib.sha256(raw).hexdigest()[:10]

def parse_failures(s):
    if not s or s == "none":
        return frozenset()
    try:
        values = frozenset(int(n) for n in s.split(","))
        if min(values) < 1:
            raise ValueError
    except ValueError:
        raise argparse.ArgumentTypeError("use a list like 2,5 or none")
    return values

class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send(self, code, data, event=False):
        body = data.encode("utf8") if event else json.dumps(data,ensure_ascii=False).encode("utf8")
        self.send_response(code)
        self.send_header("Content-Type",("text/event-stream" if event else "application/json") + "; charset=utf-8")
        self.send_header("Content-Length",str(len(body)))
        self.send_header("Connection","close")
        self.end_headers()
        self.wfile.write(body)
        self.wfile.flush()

    def do_GET(self):
        if urlsplit(self.path).path.rstrip("/") != "/v1/models":
            self.send(404, {})
            return
        self.send(200, {"object":"list","data":[{"id":"fixture","object":"model","owned_by":"local"}]})

    def do_POST(self):
        if urlsplit(self.path).path.rstrip("/") != "/v1/chat/completions":
            self.send(404, {})
            return
        try:
            length = int(self.headers["Content-Length"])
            if not 1 <= length <= 5*1024*1024:
                raise ValueError
            req = json.loads(self.rfile.read(length))
            if req["model"] != "fixture":
                raise ValueError
            q = json.loads(req["messages"][-1]["content"])
            rows = q["transcript"]
            match = re.search(r"\bM27([A-Z0-9]{1,6})S([123])L(\d{3})\b",rows[0]["text"])
            if not match:
                raise ValueError
            marker = match.group()
            section = int(match[2])
            if int(match[3]) != 1 + 350*(section-1) or rows[0]["line"] != 1:
                raise ValueError
            if len(rows) != (1 if section == 3 else 350):
                raise ValueError
        except (KeyError, TypeError, ValueError, IndexError, AttributeError):
            self.send(400, {"error":{"message":"Expected the synthetic 701-line meeting, model fixture."}})
            return
        self.server.calls += 1
        call = self.server.calls
        fail = call in self.server.fail_on
        print(f"CALL {call} marker={marker} section={section} template={digest(q.get('template'))} reference={digest(q.get('reference'))} selected={digest(q.get('selected'))} citation={'invalid' if fail else 'valid'}",flush=True)
        item = {"line":1,"quote":"NOT_PRESENT_IN_FIXTURE" if fail else marker,"point":f"确认第{section}项"}
        if q.get("template"):
            item["section"] = 1
        content = json.dumps({"items":[item]},ensure_ascii=False)
        base = {"id":f"chatcmpl-m27-{call}","model":"fixture"}
        if req.get("stream"):
            base["object"] = "chat.completion.chunk"
            events = [{"index":0,"delta":{"role":"assistant","content":content}}, {"index":0,"delta":{},"finish_reason":"stop"}]
            body = "".join("data: "+json.dumps({**base,"choices":[e]},ensure_ascii=False)+"\n\n" for e in events)
            self.send(200,body+"data: [DONE]\n\n",event=True)
        else:
            self.send(200,{**base,"object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":content},"finish_reason":"stop"}]})

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--sample",metavar="TAG",help="emit 701 synthetic rows, no server")
    parser.add_argument("--fail-on",type=parse_failures,default="2")
    args=parser.parse_args()
    if args.sample is not None:
        if not re.fullmatch("[A-Z0-9]{1,6}",args.sample):
            parser.error("sample tag must contain 1 to 6 uppercase letters or digits")
        sys.stdout.buffer.write(("\n".join(transcript(args.sample))+"\n").encode("utf8"))
        return
    class ExclusiveServer(HTTPServer):
        allow_reuse_address=False
        def server_bind(self):
            import socket
            if hasattr(socket,"SO_EXCLUSIVEADDRUSE"):
                self.socket.setsockopt(socket.SOL_SOCKET,socket.SO_EXCLUSIVEADDRUSE,1)
            super().server_bind()
    try:
        server=ExclusiveServer(("127.0.0.1",19733),Handler)
    except OSError:
        sys.exit("Port 19733 unavailable. No server started.")
    with server:
        server.calls=0
        server.fail_on=args.fail_on
        print("READY fixture 127.0.0.1:19733/v1",flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass

if __name__ == "__main__":
    main()
