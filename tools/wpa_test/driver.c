/*
 * An access point's radio for hostapd that is a socket: run.sh puts this in
 * place of hostapd's "none" driver, so that its own code (WPA2, WPA3, frame
 * protection) can be joined by the kernel's (../hosttests/tests/wifi_hostapd.rs).
 *
 * VEILOS_AIR names a Unix socket (SOCK_SEQPACKET) made here. Each message is a
 * kind and a payload. From the station:
 *   S          send me your beacon (a passive scan)
 *   F frame    a management frame, as it goes over the air
 *   E eapol    an EAPOL frame
 * To it:
 *   B frame    the beacon
 *   F frame    a management frame
 *   E eapol
 *   K alg number key    hostapd installed a key (c: CCMP, b: BIP)
 *
 * Protected frames to one station go as a card leaves them once decrypted:
 * with the CCMP header and room for the MIC, the encryption itself being the
 * card's work. Those to all are signed here (BIP), which the kernel checks.
 */
#include "includes.h"
#include <sys/socket.h>
#include <sys/un.h>

#include "common.h"
#include "driver.h"
#include "eloop.h"
#include "common/ieee802_11_defs.h"
#include "crypto/aes_wrap.h"

struct radio {
	void *hapd;
	int listener, station;
	u8 addr[ETH_ALEN];
	u8 *head, *tail;
	size_t head_len, tail_len;
	u8 igtk[16];
	int igtk_id;
	u64 ipn;
	int has_key; /* the station's pairwise key is in */
};

static void put_le48(u8 *a, u64 v)
{
	WPA_PUT_LE32(a, v);
	WPA_PUT_LE16(a + 4, v >> 32);
}

static void say(struct radio *r, char kind, const void *data, size_t len)
{
	u8 b[4096];

	if (r->station < 0 || len >= sizeof(b))
		return;
	b[0] = kind;
	os_memcpy(b + 1, data, len);
	if (send(r->station, b, len + 1, MSG_NOSIGNAL | MSG_DONTWAIT) < 0)
		wpa_printf(MSG_INFO, "air: send: %s", strerror(errno));
}

static void beacon(struct radio *r)
{
	static const u8 tim[] = { WLAN_EID_TIM, 4, 0, 2, 0, 0 };
	u8 b[2048];
	size_t n = 0;

	if (!r->head || r->head_len + sizeof(tim) + r->tail_len > sizeof(b))
		return;
	os_memcpy(b, r->head, r->head_len);
	n = r->head_len;
	os_memcpy(b + n, tim, sizeof(tim));
	n += sizeof(tim);
	os_memcpy(b + n, r->tail, r->tail_len);
	say(r, 'B', b, n + r->tail_len);
}

static void heard(int sock, void *ctx, void *unused)
{
	struct radio *r = ctx;
	u8 b[4096], plain[4096];
	union wpa_event_data ev;
	ssize_t n = recv(sock, b, sizeof(b), 0);
	u8 *f = b + 1;

	if (n <= 0) {
		eloop_unregister_read_sock(sock);
		close(sock);
		if (r->station == sock)
			r->station = -1;
		return;
	}
	n--;
	os_memset(&ev, 0, sizeof(ev));
	if (b[0] == 'S') {
		beacon(r);
	} else if (b[0] == 'E') {
		ev.eapol_rx.src = (const u8 *) "\x02\x00\x00\x00\x00\x07";
		ev.eapol_rx.data = f;
		ev.eapol_rx.data_len = n;
		wpa_supplicant_event(r->hapd, EVENT_EAPOL_RX, &ev);
	} else if (b[0] == 'F' && n >= 24) {
		if (f[1] & 0x40) {
			/* Header, the encryption's 8 bytes, body, MIC. */
			if (n < 24 + 16 || !r->has_key || !(f[27] & 0x20))
				return;
			os_memcpy(plain, f, 24);
			os_memcpy(plain + 24, f + 32, n - 40);
			f = plain;
			n -= 16;
		}
		ev.rx_mgmt.frame = f;
		ev.rx_mgmt.frame_len = n;
		ev.rx_mgmt.freq = 2437;
		ev.rx_mgmt.ssi_signal = -50;
		wpa_supplicant_event(r->hapd, EVENT_RX_MGMT, &ev);
	}
}

static void joined(int sock, void *ctx, void *unused)
{
	struct radio *r = ctx;
	int s = accept(sock, NULL, NULL);

	if (s < 0)
		return;
	r->station = s;
	eloop_register_read_sock(s, heard, r, NULL);
}

static void * radio_init(struct hostapd_data *hapd, struct wpa_init_params *p)
{
	struct radio *r = os_zalloc(sizeof(*r));
	struct sockaddr_un a = { .sun_family = AF_UNIX };

	os_strlcpy(a.sun_path, getenv("VEILOS_AIR"), sizeof(a.sun_path));
	unlink(a.sun_path);
	r->hapd = hapd;
	r->station = -1;
	os_memcpy(r->addr, "\x02\x00\x00\x00\x00\x01", ETH_ALEN);
	os_memcpy(p->own_addr, r->addr, ETH_ALEN);
	r->listener = socket(AF_UNIX, SOCK_SEQPACKET, 0);
	if (bind(r->listener, (struct sockaddr *) &a, sizeof(a)) < 0 ||
	    listen(r->listener, 4) < 0) {
		perror("air");
		return NULL;
	}
	eloop_register_read_sock(r->listener, joined, r, NULL);
	return r;
}

static void radio_deinit(void *priv)
{
	struct radio *r = priv;

	close(r->listener);
	os_free(r->head);
	os_free(r->tail);
	os_free(r);
}

static int radio_capa(void *priv, struct wpa_driver_capa *c)
{
	os_memset(c, 0, sizeof(*c));
	c->key_mgmt = WPA_DRIVER_CAPA_KEY_MGMT_WPA2_PSK |
		WPA_DRIVER_CAPA_KEY_MGMT_SAE;
	c->enc = WPA_DRIVER_CAPA_ENC_CCMP | WPA_DRIVER_CAPA_ENC_BIP;
	c->flags = WPA_DRIVER_FLAGS_AP | WPA_DRIVER_FLAGS_AP_MLME |
		WPA_DRIVER_FLAGS_SAE | WPA_DRIVER_FLAGS_INACTIVITY_TIMER;
	return 0;
}

static struct hostapd_hw_modes * radio_modes(void *priv, u16 *n, u16 *flags,
					     u8 *dfs)
{
	static const int rates[] = { 10, 20, 55, 110, 60, 90, 120, 180, 240, 360, 480, 540 };
	struct hostapd_hw_modes *m = os_zalloc(sizeof(*m));

	*n = 1;
	*flags = 0;
	*dfs = 0;
	m->mode = HOSTAPD_MODE_IEEE80211G;
	m->num_channels = 1;
	m->channels = os_zalloc(sizeof(*m->channels));
	m->channels[0].chan = 6;
	m->channels[0].freq = 2437;
	m->channels[0].max_tx_power = 20;
	m->num_rates = ARRAY_SIZE(rates);
	m->rates = os_memdup(rates, sizeof(rates));
	return m;
}

static int radio_ap(void *priv, struct wpa_driver_ap_params *p)
{
	struct radio *r = priv;

	os_free(r->head);
	os_free(r->tail);
	r->head = os_memdup(p->head, p->head_len);
	r->head_len = p->head_len;
	r->tail = os_memdup(p->tail, p->tail_len);
	r->tail_len = p->tail_len;
	return 0;
}

static void sent(void *ctx, void *frame)
{
	struct radio *r = ctx;
	struct wpabuf *f = frame;
	const struct ieee80211_hdr *h = wpabuf_head(f);
	union wpa_event_data ev;

	os_memset(&ev, 0, sizeof(ev));
	ev.tx_status.type = WLAN_FC_GET_TYPE(le_to_host16(h->frame_control));
	ev.tx_status.stype = WLAN_FC_GET_STYPE(le_to_host16(h->frame_control));
	ev.tx_status.dst = h->addr1;
	ev.tx_status.data = wpabuf_head(f);
	ev.tx_status.data_len = wpabuf_len(f);
	ev.tx_status.ack = 1;
	wpa_supplicant_event(r->hapd, EVENT_TX_STATUS, &ev);
	wpabuf_free(f);
}

static int radio_send(void *priv, const u8 *f, size_t len, int noack,
		      unsigned int freq, const u16 *csa, size_t csa_len,
		      int no_encrypt, unsigned int wait)
{
	struct radio *r = priv;
	int type = f[0] >> 4;
	int robust = type == 10 || type == 12 || type == 13;
	size_t plain_len = len;
	u8 b[4096];

	if (len + 18 > sizeof(b))
		return -1;
	os_memcpy(b, f, len);
	if (robust && (f[4] & 1) && r->igtk_id) {
		u8 *e = b + len, d[4096], mac[16];

		r->ipn++;
		e[0] = 76;
		e[1] = 16;
		WPA_PUT_LE16(e + 2, r->igtk_id);
		put_le48(e + 4, r->ipn);
		os_memset(e + 10, 0, 8);
		/* Without the duration and sequence number. */
		os_memcpy(d, b, 2);
		os_memcpy(d + 2, b + 4, 18);
		os_memcpy(d + 20, b + 24, len - 24 + 18);
		if (omac1_aes_128(r->igtk, d, len - 4 + 18, mac))
			return -1;
		os_memcpy(e + 10, mac, 8);
		len += 18;
	} else if (robust && !(f[4] & 1) && r->has_key && !no_encrypt) {
		b[1] |= 0x40;
		os_memset(b + 24, 0, 8);
		b[27] = 0x20;
		os_memcpy(b + 32, f + 24, len - 24);
		os_memset(b + 8 + len, 0xEE, 8);
		len += 16;
	}
	say(r, 'F', b, len);
	if (!(f[4] & 1) && !noack)
		eloop_register_timeout(0, 0, sent, r,
				       wpabuf_alloc_copy(f, plain_len));
	return 0;
}

static int radio_action(void *priv, unsigned int freq, unsigned int wait,
			const u8 *dst, const u8 *src, const u8 *bssid,
			const u8 *data, size_t len, int no_cck)
{
	u8 b[2048] = { 13 << 4 };

	os_memcpy(b + 4, dst, 6);
	os_memcpy(b + 10, src, 6);
	os_memcpy(b + 16, bssid, 6);
	os_memcpy(b + 24, data, len);
	return radio_send(priv, b, 24 + len, 0, 0, NULL, 0, 0, 0);
}

static int leave(void *priv, int kind, const u8 *own, const u8 *addr, u16 why)
{
	u8 b[26] = { kind << 4 };

	os_memcpy(b + 4, addr, 6);
	os_memcpy(b + 10, own, 6);
	os_memcpy(b + 16, own, 6);
	WPA_PUT_LE16(b + 24, why);
	return radio_send(priv, b, sizeof(b), 0, 0, NULL, 0, 0, 0);
}

static int radio_deauth(void *priv, const u8 *own, const u8 *addr, u16 why)
{
	return leave(priv, 12, own, addr, why);
}

static int radio_disassoc(void *priv, const u8 *own, const u8 *addr, u16 why)
{
	return leave(priv, 10, own, addr, why);
}

static int radio_eapol(void *priv, const u8 *addr, const u8 *data, size_t len,
		       int encrypt, const u8 *own, u32 flags)
{
	say(priv, 'E', data, len);
	return 0;
}

static int radio_key(void *priv, struct wpa_driver_set_key_params *p)
{
	struct radio *r = priv;
	u8 b[18];

	if (p->alg == WPA_ALG_NONE || p->key_len != 16) {
		if (p->key_idx == 0 && p->addr && !is_broadcast_ether_addr(p->addr))
			r->has_key = 0;
		return 0;
	}
	b[0] = p->alg == WPA_ALG_BIP_CMAC_128 ? 'b' : 'c';
	b[1] = p->key_idx;
	os_memcpy(b + 2, p->key, 16);
	if (b[0] == 'b') {
		os_memcpy(r->igtk, p->key, 16);
		r->igtk_id = p->key_idx;
		r->ipn = 0;
	} else if (p->key_flag & KEY_FLAG_PAIRWISE) {
		r->has_key = 1;
	}
	say(r, 'K', b, sizeof(b));
	return 0;
}

static int radio_seqnum(const char *ifname, void *priv, const u8 *addr, int idx,
			u8 *seq)
{
	struct radio *r = priv;

	os_memset(seq, 0, 8);
	if (idx >= 4)
		put_le48(seq, r->ipn);
	return 0;
}

static int radio_sta_add(void *priv, struct hostapd_sta_add_params *p)
{
	return 0;
}

static int radio_sta_remove(void *priv, const u8 *addr)
{
	return 0;
}

static int radio_flags(void *priv, const u8 *addr, unsigned int total,
		       unsigned int or, unsigned int and)
{
	return 0;
}

static int radio_ok(void *priv)
{
	return 0;
}

static int radio_freq(void *priv, struct hostapd_freq_params *f)
{
	return 0;
}

const struct wpa_driver_ops wpa_driver_none_ops = {
	.name = "none",
	.desc = "a socket, for VEILOS's tests",
	.hapd_init = radio_init,
	.hapd_deinit = radio_deinit,
	.get_capa = radio_capa,
	.get_hw_feature_data = radio_modes,
	.set_ap = radio_ap,
	.set_freq = radio_freq,
	.send_mlme = radio_send,
	.send_action = radio_action,
	.sta_deauth = radio_deauth,
	.sta_disassoc = radio_disassoc,
	.hapd_send_eapol = radio_eapol,
	.set_key = radio_key,
	.get_seqnum = radio_seqnum,
	.sta_add = radio_sta_add,
	.sta_remove = radio_sta_remove,
	.sta_set_flags = radio_flags,
	.flush = radio_ok,
};
