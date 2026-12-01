"""A stand-in for MakerWorld's CDN on 127.0.0.1, to try the app's MakerWorld links
(apps/gui/src/app/link.rs): serves the files of one folder.

  /m/<file>      the file, in 64 KB pieces every 20 ms (progress shows)
  /cd/<file>     the same with a Content-Disposition name
  /stall/<file>  64 KB of the file, then nothing for 10 minutes
  /403 /404      those statuses
  /html/<x.3mf>  a login page in place of the file

python -I scripts/link_server.py <folder> <port>, then
nudl-gui --screenshot <dir> --only link --link-answer yes --link "bambustudio://open?file=http%3A%2F%2F127.0.0.1%3A<port>%2Fm%2F<file>"
(a bare link must come alone: the test options go with --link in a screenshot run)
"""
import http.server
import os
import sys
import time
import urllib.parse

ROOT = os.path.abspath(sys.argv[1])
PORT = int(sys.argv[2])


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        path = urllib.parse.urlparse(self.path).path
        parts = [urllib.parse.unquote(p) for p in path.split('/') if p]
        if parts in (['403'], ['404']):
            self.send_response(int(parts[0]))
            self.send_header('Content-Length', '0')
            self.end_headers()
            return
        if parts and parts[0] == 'html':
            body = b'<!DOCTYPE html><html><body>Log in to MakerWorld</body></html>'
            self.send_response(200)
            self.send_header('Content-Type', 'text/html')
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if len(parts) == 2 and parts[0] == 'stall':
            # The answer and 64 KB of the file, then silence (the app gives up after NUDL_LINK_STALL_SECS).
            data = open(os.path.join(ROOT, os.path.basename(parts[1])), 'rb').read()
            self.send_response(200)
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data[:65536])
            self.wfile.flush()
            time.sleep(600)
            return
        if len(parts) == 2 and parts[0] in ('m', 'cd'):
            name = os.path.basename(parts[1])
            file = os.path.join(ROOT, name)
            if not os.path.isfile(file):
                self.send_error(404)
                return
            data = open(file, 'rb').read()
            self.send_response(200)
            self.send_header('Content-Type', 'application/octet-stream')
            self.send_header('Content-Length', str(len(data)))
            if parts[0] == 'cd':
                self.send_header('Content-Disposition', f'attachment; filename="{name}"')
            self.end_headers()
            for at in range(0, len(data), 65536):
                self.wfile.write(data[at:at + 65536])
                self.wfile.flush()
                time.sleep(0.02)
            return
        self.send_error(404)


http.server.ThreadingHTTPServer(('127.0.0.1', PORT), Handler).serve_forever()
