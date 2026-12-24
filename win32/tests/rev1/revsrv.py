#!/usr/bin/env python3
"""revsrv.py DIR -- the servers rev1 talks to, on this machine (VEILOS reaches
it as 10.0.2.2). Makes a CA in DIR with openssl (dir/ca.der is what the guest
must trust), one certificate for each case in rev1/src/cases.txt, and serves:

  47100+n     TLS for case n (openssl s_server; stapling where the case says)
  47090       OCSP (POST /ocsp/CASE) and CRLs (GET /crl/CASE), over HTTP
  47091       takes connections and never answers

Nothing listens on 47099. Needs openssl 3 and faketime (for old answers).
Prints "ready" when it's all up; everything ends with it."""
import http.server, os, re, socket, subprocess, sys, threading, time

HERE = os.path.dirname(os.path.abspath(__file__))
HOST = "10.0.2.2"
HTTP, SILENT, NOBODY, TLS = 47090, 47091, 47099, 47100
CASES = [l.split()[0] for l in open(os.path.join(HERE, "rev1/src/cases.txt"))]


class Ca:
    def __init__(self, d):
        self.d = os.path.abspath(d)
        os.makedirs(self.d, exist_ok=True)
        self.serial = 0x1000
        self.log = []
        for ca in ("ca", "other"):
            self.key(ca)
            self.run("req", "-x509", "-new", "-key", ca + ".key", "-out", ca + ".pem", "-days", "3650", "-subj", "/CN=VEILOS revocation test " + ca,
                     "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign,cRLSign")
        self.run("x509", "-in", "ca.pem", "-outform", "DER", "-out", "ca.der")
        self.cert("responder", "ca", "extendedKeyUsage=OCSPSigning\nkeyUsage=digitalSignature\nnoCheck=ignored\n")
        for m, crl in (("middle", "middle-good"), ("middle-bad", "middle-revoked")):
            self.cert(m, "ca", "basicConstraints=critical,CA:TRUE,pathlen:0\nkeyUsage=critical,keyCertSign,cRLSign\ncrlDistributionPoints=URI:%s\n" % self.url("crl", crl))

    def run(self, *a, fake=None, **k):
        a = ["openssl", *a]
        if fake:
            a = ["faketime", "-f", fake, *a]
        r = subprocess.run(a, cwd=self.d, capture_output=True, **k)
        if r.returncode:
            raise SystemExit("%s: %s" % (" ".join(a), r.stderr.decode()))
        return r.stdout

    def url(self, kind, case):
        return "http://%s:%d/%s/%s" % (HOST, HTTP, kind, case)

    def write(self, name, text):
        with open(os.path.join(self.d, name), "w") as f:
            f.write(text)

    def key(self, name):
        self.run("ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", name + ".key")

    def cert(self, name, ca, ext, fake=None, days=30):
        self.serial += 1
        self.key(name)
        self.run("req", "-new", "-key", name + ".key", "-subj", "/CN=" + name, "-out", name + ".csr")
        # OpenSSL has a name for id-pkix-ocsp-nocheck: noCheck.
        self.write(name + ".ext", ext)
        self.run("x509", "-req", "-sha256", "-in", name + ".csr", "-CA", ca + ".pem", "-CAkey", ca + ".key", "-set_serial", hex(self.serial), "-days", str(days),
                 "-extfile", name + ".ext", "-out", name + ".pem", fake=fake)
        return self.serial

    def index(self, name, serial, revoked, known=True):
        """openssl's database: what it answers OCSP from and makes CRLs of."""
        s = "%X" % serial if known else "9999"
        self.write(name + ".idx", ("R\t491231235959Z\t261201000000Z,keyCompromise\t%s\tunknown\t/CN=x\n" if revoked else "V\t491231235959Z\t\t%s\tunknown\t/CN=x\n") % s)
        self.write(name + ".idx.attr", "unique_subject = no\n")

    def crl(self, name, by, fake=None):
        self.write(name + ".cnf", "[ca]\ndefault_ca=c\n[c]\ndatabase=%s.idx\ndefault_md=sha256\ncrl_extensions=e\n[e]\nauthorityKeyIdentifier=keyid\n" % name)
        self.run("ca", "-gencrl", "-config", name + ".cnf", "-cert", by + ".pem", "-keyfile", by + ".key", "-crldays", "7", "-out", name + ".crl.pem", fake=fake)
        self.run("crl", "-in", name + ".crl.pem", "-outform", "DER", "-out", name + ".crl")

    def ocsp(self, name, request, signer="ca", fake=None):
        """An answer to a request (a file)."""
        out = "%s.%d.resp" % (name, threading.get_ident())
        self.run("ocsp", "-index", name + ".idx", "-CA", "ca.pem", "-rsigner", signer + ".pem", "-rkey", signer + ".key", "-reqin", request, "-respout", out, "-ndays", "1", fake=fake)
        return os.path.join(self.d, out)


OLD = "-10d"


def make(ca):
    """Each case's certificate, and its server's extra arguments."""
    servers = []
    base = "subjectAltName=DNS:rev.test,IP:10.0.2.2\nbasicConstraints=CA:FALSE\n"
    for case in CASES:
        issuer, names, ext, more = "ca", base, "", []
        ocsp = lambda u: "authorityInfoAccess=OCSP;URI:%s\n" % u
        crl = lambda u: "crlDistributionPoints=URI:%s\n" % u
        nobody = "http://%s:%d/" % (HOST, NOBODY)
        fake, days = None, 30
        if case.endswith("-ocsp") or case == "wrong-nonce":
            ext = ocsp(ca.url("ocsp", case))
        elif case.endswith("-crl"):
            ext = crl(ca.url("crl", case) if case != "https-crl" else "https://%s:%d/crl" % (HOST, HTTP))
        elif case == "refused" or case.startswith("stapled"):
            ext = ocsp(nobody + "ocsp") + crl(nobody + "crl")
        elif case == "silent":
            ext = ocsp("http://%s:%d/ocsp" % (HOST, SILENT)) + crl("http://%s:%d/crl" % (HOST, SILENT))
        elif case == "fallback":
            ext = ocsp(nobody + "ocsp") + crl(ca.url("crl", case))
        elif case.startswith("middle"):
            issuer = "middle" if case == "middle-good" else "middle-bad"
            ext = crl(ca.url("crl", case + "-end"))
        elif case == "expired":
            ext, fake, days = ocsp(ca.url("ocsp", "good-ocsp")), "-60d", 30
        elif case == "untrusted":
            issuer = "other"
        elif case == "client-only":
            ext = "extendedKeyUsage=clientAuth\n"
        serial = ca.cert(case, issuer, names + ext, fake, days)
        ca.index(case, serial, "revoked" in case and not case.startswith("middle"), case != "unknown-ocsp")
        old = OLD if "expired-" in case or "-expired" in case else None
        if case.endswith("-crl") or case == "fallback":
            ca.crl(case, "other" if case == "wrong-crl" else "ca", old)
        if case.startswith("middle"):
            ca.index(case + "-end", serial, False)
            ca.crl(case + "-end", issuer)
            ca.index(case, int(ca.run("x509", "-in", issuer + ".pem", "-noout", "-serial").decode().split("=")[1], 16), case == "middle-revoked")
            ca.crl(case, "ca")
            more = ["-cert_chain", issuer + ".pem"]
        if case.startswith("stapled") or case == "wrong-nonce":
            ca.run("ocsp", "-issuer", "ca.pem", "-cert", case + ".pem", "-reqout", case + ".req", *(["-no_nonce"] if case != "wrong-nonce" else []))
            staple = ca.ocsp(case, case + ".req", "other" if case == "stapled-wrong" else "ca", old)
            if case == "wrong-nonce":
                os.rename(staple, os.path.join(ca.d, "wrong-nonce.resp"))
            else:
                more = ["-status_file", staple]
        servers.append(["-cert", case + ".pem", "-key", case + ".key", *more])
    return servers


def web(ca):
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *a):
            pass

        def give(self, data, kind):
            ca.log.append(self.command + " " + self.path)
            print("web:", self.command, self.path, flush=True)
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            m = re.fullmatch(r"/crl/([a-z-]+)", self.path)
            path = os.path.join(ca.d, (m[1] if m else "") + ".crl")
            if not m or not os.path.exists(path):
                return self.send_error(404)
            self.give(open(path, "rb").read(), "application/pkix-crl")

        def do_POST(self):
            m = re.fullmatch(r"/ocsp/([a-z-]+)", self.path)
            body = self.rfile.read(int(self.headers["Content-Length"]))
            if not m:
                return self.send_error(404)
            case = m[1]
            if case == "wrong-nonce":
                answer = os.path.join(ca.d, "wrong-nonce.resp")
            else:
                req = "%s.%d.asked" % (case, threading.get_ident())
                with open(os.path.join(ca.d, req), "wb") as f:
                    f.write(body)
                signer = {"wrong-ocsp": "other", "delegated-ocsp": "responder"}.get(case, "ca")
                answer = ca.ocsp(case, req, signer, OLD if case == "expired-ocsp" else None)
            self.give(open(answer, "rb").read(), "application/ocsp-response")

    s = http.server.ThreadingHTTPServer(("127.0.0.1", HTTP), Handler)
    s.daemon_threads = True
    threading.Thread(target=s.serve_forever, daemon=True).start()
    q = socket.socket()
    q.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    q.bind(("127.0.0.1", SILENT))
    q.listen(64)
    kept = []

    def hold():
        while True:
            kept.append(q.accept())
    threading.Thread(target=hold, daemon=True).start()


def start(d):
    """The CA's folder, and the TLS servers' processes."""
    ca = Ca(d)
    servers = make(ca)
    web(ca)
    ps = [subprocess.Popen(["openssl", "s_server", "-accept", "127.0.0.1:%d" % (TLS + i), "-www", "-quiet", *a], cwd=ca.d, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
          for i, a in enumerate(servers)]
    for i in range(len(ps)):
        for _ in range(100):
            try:
                socket.create_connection(("127.0.0.1", TLS + i), 1).close()
                break
            except OSError:
                time.sleep(0.05)
        else:
            raise SystemExit("no server for " + CASES[i])
    return ca, ps


if __name__ == "__main__":
    ca, ps = start(sys.argv[1])
    print("ready", flush=True)
    try:
        threading.Event().wait()
    finally:
        for p in ps:
            p.kill()
