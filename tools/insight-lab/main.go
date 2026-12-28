// The programs of the insight lab: the websites, the DNS server and the
// applications. lab.py starts them in the namespaces of one run.
package main

import (
	"bufio"
	"context"
	"crypto/aes"
	"crypto/cipher"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/hkdf"
	"crypto/rand"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/binary"
	"encoding/json"
	"encoding/pem"
	"errors"
	"fmt"
	"io"
	"log"
	"math/big"
	mrand "math/rand/v2"
	"net"
	"net/http"
	"net/netip"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"
)

func main() {
	log.SetFlags(log.Lmicroseconds)
	if len(os.Args) < 3 {
		log.Fatal("usage: labtool pki|site|dns|client <dir>")
	}
	dir := os.Args[2]
	switch os.Args[1] {
	case "pki":
		pki(dir)
	case "site":
		site(dir)
	case "dns":
		dns(dir)
	case "client":
		client(dir)
	default:
		log.Fatal("unknown program")
	}
}

func must[T any](v T, err error) T {
	if err != nil {
		log.Fatal(err)
	}
	return v
}

// ---- control ----

type SiteState struct {
	Mode    string `json:"mode"` // "", refuse, reset (after the first bytes), hang (never answers)
	ThinkMs int    `json:"think_ms"`
}
type Control struct {
	Sites map[string]SiteState `json:"sites"`
	DNS   struct {
		Mode    string            `json:"mode"` // "", drop, servfail
		DelayMs int               `json:"delay_ms"`
		Poison  map[string]string `json:"poison"`
	} `json:"dns"`
}

type controlFile struct {
	mu   sync.RWMutex
	now  Control
	hook func(Control)
}

// The control file is replaced atomically by lab.py; poll it.
func watchControl(path string, hook func(Control)) *controlFile {
	c := &controlFile{hook: hook}
	var last string
	read := func() {
		b, err := os.ReadFile(path)
		if err != nil || string(b) == last {
			return
		}
		var v Control
		if json.Unmarshal(b, &v) != nil {
			return
		}
		last = string(b)
		c.mu.Lock()
		c.now = v
		c.mu.Unlock()
		if hook != nil {
			hook(v)
		}
	}
	read()
	go func() {
		for {
			time.Sleep(50 * time.Millisecond)
			read()
		}
	}()
	return c
}
func (c *controlFile) get() Control {
	c.mu.RLock()
	defer c.mu.RUnlock()
	return c.now
}

type Hosts struct {
	V4 map[string]string `json:"v4"`
	V6 map[string]string `json:"v6"`
}

func readHosts(dir string) Hosts {
	var h Hosts
	if err := json.Unmarshal(must(os.ReadFile(filepath.Join(dir, "hosts.json"))), &h); err != nil {
		log.Fatal(err)
	}
	return h
}

// ---- certificates ----

func pki(dir string) {
	caKey := must(ecdsa.GenerateKey(elliptic.P256(), rand.Reader))
	ca := &x509.Certificate{SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "lab"},
		NotBefore: time.Now().Add(-time.Hour), NotAfter: time.Now().AddDate(1, 0, 0),
		IsCA: true, KeyUsage: x509.KeyUsageCertSign, BasicConstraintsValid: true}
	caDer := must(x509.CreateCertificate(rand.Reader, ca, ca, &caKey.PublicKey, caKey))
	key := must(ecdsa.GenerateKey(elliptic.P256(), rand.Reader))
	names := []string{"*.node-lab.com"}
	for name := range readHosts(dir).V4 {
		names = append(names, name, "*."+name)
	}
	leaf := &x509.Certificate{SerialNumber: big.NewInt(2), Subject: pkix.Name{CommonName: "leaf"},
		NotBefore: time.Now().Add(-time.Hour), NotAfter: time.Now().AddDate(0, 6, 0), DNSNames: names,
		KeyUsage: x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth}}
	// Extra bytes make the first flight of the server as long as a real
	// site's chain, so that it takes full-size segments.
	leaf.Subject.OrganizationalUnit = []string{strings.Repeat("x", 2400)}
	der := must(x509.CreateCertificate(rand.Reader, leaf, must(x509.ParseCertificate(caDer)), &key.PublicKey, caKey))
	write := func(name, kind string, bytes []byte) {
		p := pem.EncodeToMemory(&pem.Block{Type: kind, Bytes: bytes})
		if err := os.WriteFile(filepath.Join(dir, name), p, 0o600); err != nil {
			log.Fatal(err)
		}
	}
	write("ca.pem", "CERTIFICATE", caDer)
	write("leaf.pem", "CERTIFICATE", der)
	write("leaf.key", "EC PRIVATE KEY", must(x509.MarshalECPrivateKey(key)))
}

// ---- websites ----

type listenerSet struct {
	mu   sync.Mutex
	open map[string]net.Listener
}

func site(dir string) {
	hosts := readHosts(dir)
	cert := must(tls.LoadX509KeyPair(filepath.Join(dir, "leaf.pem"), filepath.Join(dir, "leaf.key")))
	conf := &tls.Config{Certificates: []tls.Certificate{cert}, NextProtos: []string{"http/1.1"}}
	var ctl *controlFile
	mux := http.NewServeMux()
	mux.HandleFunc("/", func(w http.ResponseWriter, r *http.Request) {
		q := r.URL.Query()
		n, _ := strconv.Atoi(q.Get("n"))
		hold, _ := strconv.Atoi(q.Get("hold"))
		io.Copy(io.Discard, r.Body)
		time.Sleep(time.Duration(hold+ctl.get().Sites[r.Host].ThinkMs) * time.Millisecond)
		w.Header().Set("Content-Length", strconv.Itoa(n))
		buf := make([]byte, 16<<10)
		for n > 0 {
			k := min(n, len(buf))
			if _, err := w.Write(buf[:k]); err != nil {
				return
			}
			n -= k
		}
	})
	server := &http.Server{Handler: mux, ErrorLog: log.New(io.Discard, "", 0)}
	set := &listenerSet{open: map[string]net.Listener{}}
	apply := func(c Control) {
		set.mu.Lock()
		defer set.mu.Unlock()
		for _, family := range []map[string]string{hosts.V4, hosts.V6} {
			for name, ip := range family {
				if strings.HasSuffix(name, "node-lab.com") {
					continue
				}
				addr := net.JoinHostPort(ip, "443")
				mode := c.Sites[name].Mode
				if l := set.open[addr]; l != nil && mode == "refuse" {
					l.Close()
					delete(set.open, addr)
				} else if l == nil && mode != "refuse" {
					l, err := net.Listen("tcp", addr)
					if err != nil {
						log.Print(err)
						continue
					}
					set.open[addr] = l
					go accept(l, name, conf, server, func() string { return ctl.get().Sites[name].Mode })
				}
			}
		}
	}
	ctl = watchControl(filepath.Join(dir, "control.json"), nil)
	apply(ctl.get())
	go func() {
		for {
			time.Sleep(50 * time.Millisecond)
			apply(ctl.get())
		}
	}()
	// QUIC: any answer to an Initial shows that the path carries UDP 443.
	for _, family := range []map[string]string{hosts.V4, hosts.V6} {
		for name, ip := range family {
			if strings.HasSuffix(name, "node-lab.com") {
				continue
			}
			go func() {
				c := must(net.ListenPacket("udp", net.JoinHostPort(ip, "443")))
				buf := make([]byte, 2048)
				answer := make([]byte, 1200)
				copy(answer, []byte{0xc0, 0, 0, 0, 1})
				for {
					n, from, err := c.ReadFrom(buf)
					if err == nil && n > 0 {
						c.WriteTo(answer, from)
					}
				}
			}()
		}
	}
	select {}
}

// connListener feeds accepted connections to the HTTP server.
type one struct {
	c    net.Conn
	done chan struct{}
	once sync.Once
}

func (o *one) Accept() (net.Conn, error) {
	var c net.Conn
	o.once.Do(func() { c = o.c })
	if c != nil {
		return c, nil
	}
	return nil, io.EOF
}
func (o *one) Close() error   { return nil }
func (o *one) Addr() net.Addr { return o.c.LocalAddr() }

func accept(l net.Listener, name string, conf *tls.Config, server *http.Server, mode func() string) {
	for {
		c, err := l.Accept()
		if err != nil {
			return
		}
		go func() {
			switch mode() {
			case "reset":
				buf := make([]byte, 4096)
				c.SetReadDeadline(time.Now().Add(10 * time.Second))
				c.Read(buf)
				c.(*net.TCPConn).SetLinger(0)
				c.Close()
				return
			case "hang":
				io.Copy(io.Discard, c)
				c.Close()
				return
			}
			server.Serve(&one{c: tls.Server(c, conf)})
		}()
	}
}

// ---- DNS ----

func dns(dir string) {
	hosts := readHosts(dir)
	ctl := watchControl(filepath.Join(dir, "control.json"), nil)
	c := must(net.ListenPacket("udp", ":53"))
	buf := make([]byte, 2048)
	for {
		n, from, err := c.ReadFrom(buf)
		if err != nil {
			log.Fatal(err)
		}
		query := append([]byte(nil), buf[:n]...)
		go func() {
			state := ctl.get().DNS
			if state.Mode == "drop" {
				return
			}
			time.Sleep(time.Duration(state.DelayMs) * time.Millisecond)
			if a := answer(query, hosts, state.Mode, state.Poison); a != nil {
				c.WriteTo(a, from)
			}
		}()
	}
}

func answer(q []byte, hosts Hosts, mode string, poison map[string]string) []byte {
	if len(q) < 12 {
		return nil
	}
	at, labels := 12, []string{}
	for at < len(q) && q[at] != 0 {
		l := int(q[at])
		if at+1+l > len(q) {
			return nil
		}
		labels = append(labels, string(q[at+1:at+1+l]))
		at += 1 + l
	}
	at++
	if at+4 > len(q) {
		return nil
	}
	name := strings.ToLower(strings.Join(labels, "."))
	kind := binary.BigEndian.Uint16(q[at:])
	question := q[12 : at+4]
	head := make([]byte, 12)
	copy(head, q[:2])
	head[2], head[3] = 0x81, 0x80
	head[5] = 1
	if mode == "servfail" {
		head[3] |= 2
		return append(head, question...)
	}
	if _, known := hosts.V4[name]; !known {
		// Any name under a site is the site's.
		_, name, _ = strings.Cut(name, ".")
	}
	v4, known := hosts.V4[name]
	var data []byte
	switch kind {
	case 1:
		if p := poison[name]; p != "" {
			v4 = p
		}
		if known {
			data = net.ParseIP(v4).To4()
		}
	case 28:
		if v6 := hosts.V6[name]; v6 != "" && poison[name] == "" {
			data = net.ParseIP(v6).To16()
		}
	}
	if !known {
		head[3] |= 3
		return append(head, question...)
	}
	out := append(head, question...)
	if data != nil {
		out[7] = 1
		out = append(out, 0xc0, 12, byte(kind>>8), byte(kind), 0, 1, 0, 0, 0, 30, 0, byte(len(data)))
		out = append(out, data...)
	}
	return out
}

// ---- applications ----

type Actor struct {
	Kind   string  `json:"kind"`
	Domain string  `json:"domain"`
	Every  float64 `json:"every"` // seconds between operations, on average
	Bytes  int     `json:"bytes"`
	HoldMs int     `json:"hold_ms"`
	IdleMs int     `json:"idle_ms"`
}
type Op struct {
	At     int64   `json:"at_ms"`
	Kind   string  `json:"kind"`
	Domain string  `json:"domain"`
	DNS    float64 `json:"dns_ms,omitempty"`
	Dial   float64 `json:"dial_ms,omitempty"`
	TLS    float64 `json:"tls_ms,omitempty"`
	First  float64 `json:"first_ms,omitempty"` // request to first response byte
	Total  float64 `json:"total_ms"`
	Err    string  `json:"err,omitempty"`
}

type app struct {
	conf *tls.Config
	mu   sync.Mutex
	out  *bufio.Writer
}

func (a *app) emit(op Op) {
	b, _ := json.Marshal(op)
	a.mu.Lock()
	a.out.Write(append(b, '\n'))
	a.out.Flush()
	a.mu.Unlock()
}

func ms(d time.Duration) float64 { return float64(d.Microseconds()) / 1000 }

// Applications give up: the whole operation has this long.
const patience = 10 * time.Second

func client(dir string) {
	pool := x509.NewCertPool()
	pool.AppendCertsFromPEM(must(os.ReadFile(filepath.Join(dir, "ca.pem"))))
	f := must(os.Create(filepath.Join(dir, "ops.jsonl")))
	a := &app{conf: &tls.Config{RootCAs: pool, NextProtos: []string{"http/1.1"}}, out: bufio.NewWriter(f)}
	var actors []Actor
	if err := json.Unmarshal(must(os.ReadFile(filepath.Join(dir, "actors.json"))), &actors); err != nil {
		log.Fatal(err)
	}
	for _, act := range actors {
		go func() {
			time.Sleep(time.Duration(mrand.Float64() * act.Every * float64(time.Second)))
			for {
				switch act.Kind {
				case "keepalive", "stream":
					a.persistent(act)
				case "quic":
					go a.quic(act)
				default:
					go a.short(act)
				}
				// A Poisson-like spread, so that applications do not beat.
				gap := act.Every * (0.5 + mrand.Float64())
				time.Sleep(time.Duration(gap * float64(time.Second)))
			}
		}()
	}
	select {}
}

func (a *app) connect(ctx context.Context, act Actor, op *Op) (*tls.Conn, error) {
	start := time.Now()
	r := &net.Resolver{PreferGo: true}
	ips, err := r.LookupNetIP(ctx, "ip", act.Domain)
	op.DNS = ms(time.Since(start))
	if err != nil {
		return nil, fmt.Errorf("dns: %w", err)
	}
	// Happy Eyeballs, as browsers do: IPv6 first, IPv4 250 ms later.
	dial := time.Now()
	c, err := race(ctx, ips)
	op.Dial = ms(time.Since(dial))
	if err != nil {
		return nil, fmt.Errorf("dial: %w", err)
	}
	if act.Kind == "lazy" {
		time.Sleep(time.Duration(act.IdleMs) * time.Millisecond)
	}
	hs := time.Now()
	conf := a.conf.Clone()
	conf.ServerName = act.Domain
	t := tls.Client(c, conf)
	if err := t.HandshakeContext(ctx); err != nil {
		c.Close()
		return nil, fmt.Errorf("tls: %w", err)
	}
	op.TLS = ms(time.Since(hs))
	return t, nil
}

func race(ctx context.Context, ips []netip.Addr) (net.Conn, error) {
	var v4, v6 []netip.Addr
	for _, ip := range ips {
		if ip.Unmap().Is4() {
			v4 = append(v4, ip.Unmap())
		} else {
			v6 = append(v6, ip)
		}
	}
	type res struct {
		c   net.Conn
		err error
	}
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	out := make(chan res, 2)
	started := 0
	try := func(ip netip.Addr, wait time.Duration) {
		started++
		go func() {
			select {
			case <-time.After(wait):
			case <-ctx.Done():
				out <- res{nil, ctx.Err()}
				return
			}
			var d net.Dialer
			c, err := d.DialContext(ctx, "tcp", net.JoinHostPort(ip.String(), "443"))
			out <- res{c, err}
		}()
	}
	if len(v6) > 0 {
		try(v6[0], 0)
	}
	if len(v4) > 0 {
		wait := time.Duration(0)
		if len(v6) > 0 {
			wait = 250 * time.Millisecond
		}
		try(v4[0], wait)
	}
	err := errors.New("no address")
	for range started {
		r := <-out
		if r.err == nil {
			go func(n int) {
				for range n {
					if late := <-out; late.c != nil {
						late.c.Close()
					}
				}
			}(started - 1)
			return r.c, nil
		}
		err = r.err
		started--
	}
	return nil, err
}

func (a *app) request(c net.Conn, br *bufio.Reader, act Actor, bytes int, op *Op) error {
	start := time.Now()
	if act.Kind == "upload" {
		fmt.Fprintf(c, "POST /?n=10 HTTP/1.1\r\nHost: %s\r\nContent-Length: %d\r\n\r\n", act.Domain, bytes)
		if _, err := c.Write(make([]byte, bytes)); err != nil {
			return fmt.Errorf("write: %w", err)
		}
	} else {
		fmt.Fprintf(c, "GET /?n=%d&hold=%d HTTP/1.1\r\nHost: %s\r\n\r\n", bytes, act.HoldMs, act.Domain)
	}
	resp, err := http.ReadResponse(br, nil)
	op.First = ms(time.Since(start))
	if err != nil {
		return fmt.Errorf("read: %w", err)
	}
	_, err = io.Copy(io.Discard, resp.Body)
	if err != nil {
		return fmt.Errorf("body: %w", err)
	}
	return nil
}

func (a *app) short(act Actor) {
	op := Op{At: time.Now().UnixMilli(), Kind: act.Kind, Domain: act.Domain}
	if act.Kind == "fresh" {
		// A name nothing has asked for: no cache answers it.
		act.Domain = fmt.Sprintf("w%08x.%s", mrand.Uint32(), act.Domain)
	}
	start := time.Now()
	limit := patience + time.Duration(act.HoldMs+act.IdleMs)*time.Millisecond
	ctx, cancel := context.WithTimeout(context.Background(), limit)
	defer cancel()
	c, err := a.connect(ctx, act, &op)
	if err == nil {
		c.SetDeadline(start.Add(limit))
		err = a.request(c, bufio.NewReader(c), act, act.Bytes, &op)
		c.Close()
	}
	op.Total = ms(time.Since(start))
	if err != nil {
		op.Err = err.Error()
	}
	a.emit(op)
}

// persistent keeps one connection and asks again after a pause: a page left
// open (keepalive) or a player fetching segments (stream).
func (a *app) persistent(act Actor) {
	op := Op{At: time.Now().UnixMilli(), Kind: act.Kind + "-open", Domain: act.Domain}
	start := time.Now()
	ctx, cancel := context.WithTimeout(context.Background(), patience)
	c, err := a.connect(ctx, act, &op)
	cancel()
	op.Total = ms(time.Since(start))
	if err != nil {
		op.Err = err.Error()
		a.emit(op)
		return
	}
	a.emit(op)
	defer c.Close()
	br := bufio.NewReader(c)
	for {
		op := Op{At: time.Now().UnixMilli(), Kind: act.Kind, Domain: act.Domain}
		start := time.Now()
		c.SetDeadline(start.Add(patience))
		err := a.request(c, br, act, act.Bytes, &op)
		op.Total = ms(time.Since(start))
		if err != nil {
			op.Err = err.Error()
			a.emit(op)
			return
		}
		a.emit(op)
		if rest := time.Duration(act.Every*float64(time.Second)) - time.Since(start); rest > 0 {
			time.Sleep(rest)
		}
	}
}

// quic sends an Initial and, as browsers do, turns to TCP when nothing
// answers within 300 ms. The attempt goes on meanwhile: an Initial that got
// no answer is sent again after 1 and 3 seconds (RFC 9002, section 6.2).
func (a *app) quic(act Actor) {
	op := Op{At: time.Now().UnixMilli(), Kind: "quic", Domain: act.Domain}
	start := time.Now()
	ctx, cancel := context.WithTimeout(context.Background(), patience)
	defer cancel()
	r := &net.Resolver{PreferGo: true}
	ips, err := r.LookupNetIP(ctx, "ip4", act.Domain)
	op.DNS = ms(time.Since(start))
	if err != nil {
		op.Err = "dns: " + err.Error()
		a.emit(op)
		return
	}
	c, err := net.Dial("udp", net.JoinHostPort(ips[0].Unmap().String(), "443"))
	if err == nil {
		sent := time.Now()
		packet := initial(act.Domain)
		c.Write(packet)
		answer := make([]byte, 2048)
		c.SetReadDeadline(sent.Add(300 * time.Millisecond))
		_, err = c.Read(answer)
		op.First = ms(time.Since(sent))
		answered := err == nil
		go func() {
			defer c.Close()
			for _, wait := range []time.Duration{time.Second, 3 * time.Second} {
				if !answered {
					c.SetReadDeadline(sent.Add(wait))
					if _, err := c.Read(answer); err == nil {
						answered = true
					} else if errors.Is(err, os.ErrDeadlineExceeded) {
						c.Write(packet)
					}
				}
			}
			time.Sleep(time.Until(sent.Add(6 * time.Second)))
		}()
	}
	op.Total = ms(time.Since(start))
	if err != nil {
		op.Err = "quic: " + err.Error()
		if errors.Is(err, syscall.ECONNREFUSED) {
			op.Err = "quic: refused"
		}
		a.emit(op)
		act.Kind = "fallback"
		a.short(act)
		return
	}
	a.emit(op)
}

// initial is a QUIC v1 client Initial with a ClientHello for name (RFC 9001).
func initial(name string) []byte {
	q := tls.QUICClient(&tls.QUICConfig{TLSConfig: &tls.Config{ServerName: name, MinVersion: tls.VersionTLS13, CurvePreferences: []tls.CurveID{tls.X25519}, NextProtos: []string{"h3"}}})
	q.SetTransportParameters([]byte{0x0f, 0})
	if err := q.Start(context.Background()); err != nil {
		log.Fatal(err)
	}
	var hello []byte
	for {
		e := q.NextEvent()
		if e.Kind == tls.QUICNoEvent {
			break
		}
		if e.Kind == tls.QUICWriteData {
			hello = append(hello, e.Data...)
		}
	}
	q.Close()
	dcid := make([]byte, 8)
	rand.Read(dcid)
	salt := []byte{0x38, 0x76, 0x2c, 0xf7, 0xf5, 0x59, 0x34, 0xb3, 0x4d, 0x17, 0x9a, 0xe6, 0xa4, 0xc8, 0x0c, 0xad, 0xcc, 0xbb, 0x7f, 0x0a}
	expand := func(secret []byte, label string, n int) []byte {
		info := binary.BigEndian.AppendUint16(nil, uint16(n))
		info = append(info, byte(len("tls13 ")+len(label)))
		info = append(info, "tls13 "+label...)
		info = append(info, 0)
		return must(hkdf.Expand(sha256.New, secret, string(info), n))
	}
	secret := expand(must(hkdf.Extract(sha256.New, dcid, salt)), "client in", 32)
	key, iv, hp := expand(secret, "quic key", 16), expand(secret, "quic iv", 12), expand(secret, "quic hp", 16)
	varint2 := func(n int) []byte { return []byte{0x40 | byte(n>>8), byte(n)} }
	payload := append([]byte{0x06, 0}, varint2(len(hello))...)
	payload = append(payload, hello...)
	const size = 1200
	head := append([]byte{0xc3, 0, 0, 0, 1, 8}, dcid...)
	head = append(head, 0, 0) // no source connection ID, no token
	payload = append(payload, make([]byte, size-len(head)-2-4-16-len(payload))...)
	head = append(head, varint2(4+len(payload)+16)...)
	pn := len(head)
	head = append(head, 0, 0, 0, 0)
	block := must(aes.NewCipher(key))
	aead := must(cipher.NewGCM(block))
	packet := append(head[:pn+4:pn+4], aead.Seal(nil, iv, payload, head)...)
	mask := make([]byte, 16)
	must(aes.NewCipher(hp)).Encrypt(mask, packet[pn+4:pn+20])
	packet[0] ^= mask[0] & 0x0f
	for i := range 4 {
		packet[pn+i] ^= mask[1+i]
	}
	return packet
}
