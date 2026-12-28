# Generates loopback traffic of every kind the netstack parses. Runs as root
# inside a dedicated network namespace whose lo has MTU 1500.
import socket, time, threading, subprocess

def udp_echo(family, addr):
    s = socket.socket(family, socket.SOCK_DGRAM)
    s.bind((addr, 9000))
    def run():
        while True:
            data, peer = s.recvfrom(65535)
            s.sendto(data[:64], peer)
    threading.Thread(target=run, daemon=True).start()

def tcp_server(family, addr):
    s = socket.socket(family, socket.SOCK_STREAM)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind((addr, 8080)); s.listen()
    def run():
        while True:
            c, _ = s.accept()
            c.recv(100); c.sendall(b"HTTP/1.0 200 OK\r\n\r\nhi"); c.close()
    threading.Thread(target=run, daemon=True).start()

for fam, a in [(socket.AF_INET, "127.0.0.1"), (socket.AF_INET6, "::1")]:
    udp_echo(fam, a); tcp_server(fam, a)
time.sleep(0.2)
for fam, a in [(socket.AF_INET, "127.0.0.1"), (socket.AF_INET6, "::1")]:
    u = socket.socket(fam, socket.SOCK_DGRAM)
    u.sendto(b"hello udp", (a, 9000)); u.recvfrom(100)          # plain UDP and reply
    u.sendto(b"x" * 3000, (a, 9000)); u.recvfrom(100)           # fragmented by MTU 1500
    u.sendto(b"nobody home", (a, 9001)); time.sleep(0.05)        # ICMP port unreachable
    t = socket.create_connection((a, 8080)); t.sendall(b"GET / HTTP/1.0\r\n\r\n"); t.recv(100); t.close()
    time.sleep(0.05)
# IPv6 extension headers set through socket options (RFC 3542).
h = socket.socket(socket.AF_INET6, socket.SOCK_DGRAM)
h.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_HOPOPTS, bytes([0, 0, 1, 4, 0, 0, 0, 0]))
h.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_DSTOPTS, bytes([0, 1, 1, 12] + [0] * 12))
h.sendto(b"with extension headers", ("::1", 9000)); time.sleep(0.1)
subprocess.run(["ping", "-c", "1", "-q", "127.0.0.1"], check=True, stdout=subprocess.DEVNULL)
subprocess.run(["ping", "-c", "1", "-q", "::1"], check=True, stdout=subprocess.DEVNULL)
time.sleep(0.2)
