"""Exercise an isolated hub with synthetic records. Never prints pairing material."""
import http.client
import json
from pathlib import Path
import socket
import ssl
import subprocess
import sys
import tempfile
import time
from urllib.parse import parse_qs

if not __debug__:
    sys.exit("Run without Python optimization")
binary = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as tmp:
    data = Path(tmp) / "data"
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    command = [str(binary), "serve", "--data", str(data), "--bind"]
    for rejected in ("0.0.0.0:8870", "192.168.0.1:8870"):
        assert subprocess.run(command + [rejected],capture_output=True,timeout=5).returncode != 0
    assert not data.exists()
    proc = subprocess.Popen(command + [f"127.0.0.1:{port}"],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
    try:
        for _ in range(100):
            if proc.poll() is not None:
                raise RuntimeError("Test hub failed to start")
            try:
                with socket.create_connection(("127.0.0.1",port),timeout=1):
                    break
            except OSError:
                time.sleep(0.1)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.load_verify_locations(cadata=(data/"tls/cert.der").read_bytes())
        context.check_hostname = False  # Trust only the just-created, isolated hub certificate.
        def request(path,body=None,token=None):
            conn = http.client.HTTPSConnection("127.0.0.1",port,context=context,timeout=5)
            headers={"Content-Type":"application/json"}
            if token:
                headers["Authorization"]="Bearer "+token
            conn.request("GET" if body is None else "POST",path,None if body is None else json.dumps(body),headers)
            reply=conn.getresponse()
            assert reply.getheader("Cache-Control")=="no-store"
            result=(reply.status,reply.read())
            conn.close()
            return result
        def cli(action,*args):
            return subprocess.check_output([str(binary),action,"--data",str(data),*args],timeout=10).decode()
        def issue():
            qr=cli("pair","--url","https://100.64.0.10:8870/").split("pulse-hub:1?",1)[1].splitlines()[0]
            return {"code":parse_qs(qr)["c"][0],"device_name":"test"}
        assert request("/v1/health")[0]==401
        old,current=issue(),issue()
        assert request("/v1/pair",old)[0]!=200
        code,raw=request("/v1/pair",current)
        assert code==200
        device=json.loads(raw)
        assert request("/v1/pair",current)[0]!=200
        assert request("/v1/health",token=device["token"])[0]==200
        cli("revoke",device["device_id"])
        assert request("/v1/health",token=device["token"])[0]==401
        print("Verified bind scope, TLS, QR rotation, one use, authentication, no-store and revocation")
    finally:
        proc.terminate()
        proc.wait(timeout=10)
