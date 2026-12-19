/* net_test: step N9's test of perf.flows and sec.endpoints
 * (NATIVE_ABI_DESIGN.md §10), and of the native sockets they use.
 *
 * It runs on QEMU's user network (10.0.2.15, the host at 10.0.2.2) with,
 * on the host, TCP echo servers on 7001 and 7002, a UDP echo server on
 * 7003, nothing on 7004, a DNS server answering echo.test and other.test
 * with 10.0.2.2 (VEILOS told to ask it: NET DNS 10.0.2.2), and a forward
 * of the host's port 17005 to the guest's 7005. Its endpoints (net_test.toml)
 * are tcp 10.0.2.2:7001, udp 10.0.2.2:7003, tcp echo.test:7002 and
 * listen tcp 7005.
 *
 *  1. Started in Security Mode (sec.endpoints in force, perf.flows not):
 *     127.0.0.1 needs nothing and counts nowhere; a declared endpoint is
 *     reached through the firewall; an undeclared address, port, name or
 *     listening port is refused; echo.test's port is refused by address
 *     until echo.test has been looked up, then reached; a declared
 *     listening port is still the firewall's (which denies listening in
 *     Security Mode); a connect with no wait goes on and is waited for.
 *  2. Switched to Performance Mode by hand (MODE APP <pid> PERFORMANCE:
 *     perf.flows in force, sec.endpoints not): declared endpoints skip the
 *     firewall (`fast` counts them, datagrams each time); an undeclared
 *     connection and listening port go through the firewall's rules, not
 *     around them (the listening port is denied), so perf.flows takes the
 *     blanket Performance Mode bypass away; the declared listening port is
 *     approved and a connection from the host (through the forward) is
 *     accepted and echoed.
 *  3. perf.flows given up (sec.drop): the same endpoints go through the
 *     firewall again, a UDP destination approved before included.
 * It prints "ok:" or "FAIL:" per check and ends with the number of
 * failures. */
#include <veil.h>

static uint64_t text_len(const char *s) {
    uint64_t n = 0;
    while (s[n]) n++;
    return n;
}

static void put(const char *s) { veil_console_write(s, text_len(s)); }

static void put_dec(int64_t v) {
    char b[24];
    int i = 23, neg = v < 0;
    uint64_t u = neg ? (uint64_t)-v : (uint64_t)v;
    b[i] = 0;
    do { b[--i] = (char)('0' + u % 10); u /= 10; } while (u);
    if (neg) b[--i] = '-';
    put(b + i);
}

static int failures;

static void check(int ok, const char *what, int64_t value) {
    put(ok ? "ok: " : "FAIL: ");
    put(what);
    put(" (");
    put_dec(value);
    put(")\n");
    if (!ok) failures++;
}

static int same(const uint8_t *a, const char *b, int64_t n) {
    if (n != (int64_t)text_len(b)) return 0;
    for (int64_t i = 0; i < n; i++)
        if (a[i] != (uint8_t)b[i]) return 0;
    return 1;
}

static VeilNetAddr at(uint8_t a, uint8_t b, uint8_t c, uint8_t d, uint16_t port) {
    VeilNetAddr x = { { a, b, c, d }, port, 0 };
    return x;
}

static VeilNetInfo info(void) {
    VeilNetInfo i = { .size = sizeof i };
    if (veil_net_info(&i) != VEIL_OK) {
        put("FAIL: veil_net_info\n");
        failures++;
    }
    return i;
}

static void show(const char *when) {
    VeilNetInfo i = info();
    put("net_test: ");
    put(when);
    put(": flags ");
    put_dec(i.flags);
    put(", fast ");
    put_dec((int64_t)i.fast);
    put(", checked ");
    put_dec((int64_t)i.checked);
    put(", refused ");
    put_dec((int64_t)i.refused);
    put("\n");
}

static VeilHandle open_socket(uint32_t kind) {
    VeilHandle h = 0;
    VeilStatus s = veil_net_open(kind, &h);
    if (s != VEIL_OK) {
        check(0, "veil_net_open", s);
        return 0;
    }
    return h;
}

/* Connects a TCP socket to `to`: the status. */
static VeilStatus connect_to(VeilHandle *out, VeilNetAddr to) {
    *out = open_socket(VEIL_NET_TCP);
    return veil_net_connect(*out, &to, 10000);
}

/* Sends `text` on a connected socket and reads it back: 1 if it came back. */
static int echoes(VeilHandle h, const char *text) {
    int64_t n = (int64_t)text_len(text);
    if (veil_net_send(h, text, (uint64_t)n, 5000) != n) return 0;
    uint8_t buf[64];
    int64_t got = 0;
    while (got < n) {
        VeilStatus r = veil_net_recv(h, buf + got, sizeof buf - (uint64_t)got, 5000, 0);
        if (r <= 0) return 0;
        got += r;
    }
    return same(buf, text, got);
}

/* Sends `text` on `from` and reads it on `to` (two ends of a connection). */
static int passes(VeilHandle from, VeilHandle to, const char *text) {
    int64_t n = (int64_t)text_len(text);
    if (veil_net_send(from, text, (uint64_t)n, 5000) != n) return 0;
    uint8_t buf[64];
    VeilStatus r = veil_net_recv(to, buf, sizeof buf, 5000, 0);
    return same(buf, text, r);
}

/* A UDP echo of `text` from `to`: 1 if it came back from there. */
static int udp_echoes(VeilHandle u, VeilNetAddr to, const char *text) {
    int64_t n = (int64_t)text_len(text);
    if (veil_net_send_to(u, text, (uint64_t)n, &to) != n) return 0;
    uint8_t buf[64];
    VeilNetAddr from = { { 0 } };
    VeilStatus r = veil_net_recv(u, buf, sizeof buf, 5000, &from);
    return r == n && same(buf, text, r) && from.port == to.port && from.ip[3] == to.ip[3];
}

/* Binds a TCP socket to 0.0.0.0:port and listens: the status. */
static VeilStatus listen_on(VeilHandle *out, uint16_t port) {
    *out = open_socket(VEIL_NET_TCP);
    VeilNetAddr any = at(0, 0, 0, 0, port);
    VeilStatus s = veil_net_bind(*out, &any);
    if (s != VEIL_OK) return s;
    return veil_net_listen(*out, 4);
}

static void loopback(void) {
    VeilNetInfo before = info();
    VeilHandle l = 0, c = 0, a = 0;
    VeilStatus s = veil_net_open(VEIL_NET_TCP, &l);
    VeilNetAddr here = at(127, 0, 0, 1, 7010);
    if (s == VEIL_OK) s = veil_net_bind(l, &here);
    if (s == VEIL_OK) s = veil_net_listen(l, 2);
    if (s == VEIL_OK) s = connect_to(&c, here);
    VeilNetAddr peer = { { 0 } };
    if (s == VEIL_OK) s = veil_net_accept(l, 2000, &a, &peer);
    check(s == VEIL_OK && peer.ip[0] == 127, "127.0.0.1: listened, connected and accepted", s);
    if (s == VEIL_OK) {
        check(passes(c, a, "loop") && passes(a, c, "back"), "127.0.0.1: both ways", 0);
    }
    VeilNetInfo after = info();
    check(after.fast == before.fast && after.checked == before.checked && after.refused == before.refused,
          "127.0.0.1 is no rule's business", (int64_t)(after.checked - before.checked));
    veil_net_close(a);
    veil_net_close(c);
    veil_net_close(l);
}

static void in_security(void) {
    show("in Security Mode");
    VeilNetInfo i0 = info();
    check(i0.flags == VEIL_NET_RESTRICTED, "sec.endpoints in force, perf.flows not", i0.flags);
    check(i0.endpoints == 4, "four endpoints declared", i0.endpoints);

    loopback();

    VeilHandle t = 0;
    VeilStatus s = connect_to(&t, at(10, 0, 2, 2, 7001));
    check(s == VEIL_OK, "tcp 10.0.2.2:7001 (declared) connects", s);
    if (s == VEIL_OK) check(echoes(t, "hello 7001"), "and echoes", 0);
    VeilNetAddr peer = { { 0 } };
    s = veil_net_address(t, VEIL_NET_PEER, &peer);
    check(s == VEIL_OK && peer.port == 7001 && peer.ip[3] == 2, "its peer is 10.0.2.2:7001", peer.port);
    veil_net_close(t);
    VeilNetInfo i1 = info();
    check(i1.checked == i0.checked + 1 && i1.fast == i0.fast, "checked by the firewall, not fast", (int64_t)(i1.checked - i0.checked));

    s = connect_to(&t, at(10, 0, 2, 2, 7002));
    check(s == VEIL_DENIED, "tcp 10.0.2.2:7002 refused before echo.test is looked up", s);
    veil_net_close(t);

    VeilNetAddr found[4];
    s = veil_net_resolve("other.test", 10, found, 4);
    check(s == VEIL_DENIED, "other.test (not declared) isn't looked up", s);

    s = veil_net_resolve("Echo.Test.", 10, found, 4);
    check(s >= 1 && found[0].ip[0] == 10 && found[0].ip[3] == 2, "echo.test looked up: 10.0.2.2", s);
    s = connect_to(&t, at(10, 0, 2, 2, 7002));
    check(s == VEIL_OK, "tcp 10.0.2.2:7002 connects now, as echo.test", s);
    if (s == VEIL_OK) check(echoes(t, "hello echo.test"), "and echoes", 0);
    veil_net_close(t);

    VeilHandle u = open_socket(VEIL_NET_UDP);
    check(udp_echoes(u, at(10, 0, 2, 2, 7003), "dgram 7003"), "udp 10.0.2.2:7003 (declared) echoes", 0);
    VeilNetAddr other = at(10, 0, 2, 2, 7004);
    s = veil_net_send_to(u, "x", 1, &other);
    check(s == VEIL_DENIED, "udp 10.0.2.2:7004 refused", s);
    veil_net_close(u);

    s = connect_to(&t, at(10, 0, 2, 2, 7004));
    check(s == VEIL_DENIED, "tcp 10.0.2.2:7004 refused", s);
    veil_net_close(t);

    VeilNetInfo i2 = info();
    s = listen_on(&t, 7006);
    check(s == VEIL_DENIED, "listen tcp 7006 (not declared) refused", s);
    veil_net_close(t);
    VeilNetInfo i3 = info();
    check(i3.checked == i2.checked && i3.refused == i2.refused + 1, "by the endpoints, before the firewall", (int64_t)(i3.refused - i2.refused));
    s = listen_on(&t, 7005);
    check(s == VEIL_DENIED, "listen tcp 7005 (declared): the firewall's, which denies it in Security Mode", s);
    veil_net_close(t);
    VeilNetInfo i4 = info();
    check(i4.checked == i3.checked + 1, "the firewall checked it", (int64_t)(i4.checked - i3.checked));

    /* A connect that doesn't wait goes on; asking again waits for it. */
    t = open_socket(VEIL_NET_TCP);
    VeilNetAddr echo1 = at(10, 0, 2, 2, 7001);
    VeilStatus first = veil_net_connect(t, &echo1, 0);
    s = first == VEIL_TIMEOUT ? veil_net_connect(t, &echo1, 10000) : first;
    check((first == VEIL_TIMEOUT || first == VEIL_OK) && s == VEIL_OK, "a connect with no wait, then waited for", first);
    if (s == VEIL_OK) check(echoes(t, "late"), "and echoes", 0);
    s = veil_net_connect(t, &echo1, 0);
    check(s == VEIL_OK, "connecting again to where it is: done", s);
    veil_net_close(t);
    show("end of Security Mode");
}

static void in_performance(void) {
    show("in Performance Mode");
    VeilNetInfo p0 = info();
    check(p0.flags == VEIL_NET_FLOWS, "perf.flows in force, sec.endpoints not", p0.flags);

    VeilHandle t = 0;
    VeilStatus s = connect_to(&t, at(10, 0, 2, 2, 7001));
    check(s == VEIL_OK, "tcp 10.0.2.2:7001 connects", s);
    if (s == VEIL_OK) check(echoes(t, "fast 7001"), "and echoes", 0);
    veil_net_close(t);
    VeilNetInfo p1 = info();
    check(p1.fast == p0.fast + 1 && p1.checked == p0.checked, "approved by its endpoint, the firewall skipped", (int64_t)(p1.fast - p0.fast));

    VeilHandle u = open_socket(VEIL_NET_UDP);
    int all = 1;
    for (int k = 0; k < 3; k++) all &= udp_echoes(u, at(10, 0, 2, 2, 7003), "fast dgram");
    check(all, "three datagrams to udp 10.0.2.2:7003 echo", 0);
    VeilNetInfo p2 = info();
    check(p2.fast == p1.fast + 3 && p2.checked == p1.checked, "each one fast", (int64_t)(p2.fast - p1.fast));

    s = connect_to(&t, at(10, 0, 2, 2, 7004));
    check(s == VEIL_REFUSED, "tcp 10.0.2.2:7004 (not declared): let out, nothing listens", s);
    veil_net_close(t);
    VeilNetInfo p3 = info();
    check(p3.checked == p2.checked + 1, "through the firewall's rules, not around them", (int64_t)(p3.checked - p2.checked));

    s = listen_on(&t, 7006);
    check(s == VEIL_DENIED, "listen tcp 7006 (not declared): denied by the firewall, even in Performance Mode", s);
    veil_net_close(t);
    VeilNetInfo p4 = info();
    check(p4.checked == p3.checked + 1 && p4.refused == p3.refused + 1, "checked and refused", (int64_t)(p4.refused - p3.refused));

    VeilHandle l = 0;
    s = listen_on(&l, 7005);
    check(s == VEIL_OK, "listen tcp 7005 (declared) approved", s);
    VeilNetInfo p5 = info();
    check(p5.fast == p4.fast + 1, "fast", (int64_t)(p5.fast - p4.fast));
    if (s == VEIL_OK) {
        put("net_test: listening on 7005\n");
        VeilHandle a = 0;
        VeilNetAddr from = { { 0 } };
        s = veil_net_accept(l, 90000, &a, &from);
        check(s == VEIL_OK, "a connection from the host accepted", s);
        if (s == VEIL_OK) {
            uint8_t buf[64];
            VeilStatus r = veil_net_recv(a, buf, sizeof buf, 10000, 0);
            check(r > 0 && veil_net_send(a, buf, (uint64_t)r, 5000) == r, "what it sent echoed back", r);
            veil_net_shutdown(a, VEIL_NET_SHUT_WRITE);
            veil_net_close(a);
        }
    }
    veil_net_close(l);

    /* perf.flows given up for good: its endpoints are the firewall's again. */
    s = veil_ability_drop(VEIL_ABILITY_PERF_FLOWS);
    check(s == VEIL_OK, "perf.flows dropped", s);
    VeilNetInfo d0 = info();
    check(d0.flags == 0, "neither in force now", d0.flags);
    s = connect_to(&t, at(10, 0, 2, 2, 7001));
    check(s == VEIL_OK, "tcp 10.0.2.2:7001 still connects", s);
    veil_net_close(t);
    check(udp_echoes(u, at(10, 0, 2, 2, 7003), "after the drop"), "udp 10.0.2.2:7003 still echoes", 0);
    VeilNetInfo d1 = info();
    check(d1.fast == d0.fast && d1.checked == d0.checked + 2, "both checked by the firewall, the datagram's approval forgotten", (int64_t)(d1.checked - d0.checked));
    veil_net_close(u);
    show("after the drop");
}

static int32_t app_main(void) {
    VeilModeInfo m = { .size = sizeof m };
    veil_mode_get(&m);
    if (m.mode != VEIL_MODE_SECURITY) {
        put("net_test: start me in Security Mode\n");
        return 99;
    }
    in_security();

    put("net_test: now switch me to Performance Mode (MODE APP ... PERFORMANCE)\n");
    VeilModeEvent e = { .size = sizeof e };
    int switched = 0;
    while (veil_mode_next_event(&e, 120000) == VEIL_OK) {
        if (e.kind == VEIL_MODE_CHANGED && e.to == VEIL_MODE_PERFORMANCE) { switched = 1; break; }
    }
    if (!switched) {
        put("skipped: no switch to Performance Mode in 2 minutes\n");
    } else {
        in_performance();
    }
    put("net_test: ");
    put_dec(failures);
    put(" failures\n");
    return failures;
}

VEIL_APP_MAIN(app_main)
