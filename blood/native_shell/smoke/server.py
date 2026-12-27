"""Serves the page for pages.m, and one that no page may reach. Prints its port."""
import http.server

# How tall the page says it is tells what works in it: 1200, and 1 for WebGL, 2 for the theme, and 4 when it can't
# reach the server that it comes from or 8 when it can.
PAGE = b"""<!doctype html><html><body style="margin:0;height:1200px"><canvas id="c" width="64" height="64"></canvas><script>
var works = 0, themed = 0, shut = 0;
var gl = document.getElementById('c').getContext('webgl', {preserveDrawingBuffer: true});
if (gl) { gl.clearColor(0, 1, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); var p = new Uint8Array(4); gl.readPixels(9, 9, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, p); if (p[1] === 255) works = 1; }
function say() { parent.postMessage({jsonrpc: '2.0', method: 'ui/notifications/size-changed', params: {height: 1200 + works + themed + shut}}, '*'); }
addEventListener('message', function (e) { var p = e.data && e.data.params; if (p && p.theme === 'dark' && p.styles.variables['--background'] === '#112233') { themed = 2; say(); } });
fetch('/secret', {mode: 'no-cors'}).then(function () { shut = 8; say(); }, function () { shut = 4; say(); });
say();
</script></body></html>"""


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(PAGE if self.path.startswith("/cowork/html-render/") else b"secret")

    def log_message(self, *_):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
print(server.server_address[1], flush=True)
server.serve_forever()
