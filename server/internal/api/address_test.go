package api

import (
	"net/http/httptest"
	"net/netip"
	"testing"
)

func TestTheClientAddressIsTheLastHopNotATrustedProxy(t *testing.T) {
	p := newPolicy(&server{}, Options{TrustedProxies: []netip.Prefix{netip.MustParsePrefix("172.18.0.0/16")}})
	for _, c := range []struct {
		name, remote string
		forwarded    []string
		want         string
	}{
		{"no proxy: the connection", "203.0.113.7:5000", []string{"198.51.100.1"}, "203.0.113.7"},
		{"behind the proxy: its hop", "172.18.0.5:5000", []string{"198.51.100.1"}, "198.51.100.1"},
		// A client's forged line comes first; the proxy appends its own line: the last
		// hop the proxy saw is the client.
		{"a forged first line", "172.18.0.5:5000", []string{"10.0.0.1", "198.51.100.2"}, "198.51.100.2"},
		{"forged hops in one line", "172.18.0.5:5000", []string{"10.0.0.1, 198.51.100.3"}, "198.51.100.3"},
		{"a garbled hop: the proxy itself", "172.18.0.5:5000", []string{"nonsense"}, "172.18.0.5"},
		{"IPv4 written as IPv6", "[::ffff:203.0.113.9]:5000", nil, "203.0.113.9"},
		{"IPv6 counts by its /64", "[2001:db8:1:2:aaaa::1]:5000", nil, "2001:db8:1:2::/64"},
	} {
		r := httptest.NewRequest("GET", "/v1/feed", nil)
		r.RemoteAddr = c.remote
		for _, line := range c.forwarded {
			r.Header.Add("X-Forwarded-For", line)
		}
		if got := p.clientAddress(r); got != c.want {
			t.Errorf("%s: %s, want %s", c.name, got, c.want)
		}
	}
}
