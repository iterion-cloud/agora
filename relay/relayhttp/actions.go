package relayhttp

import (
	"net/http"

	"github.com/iterion-cloud/agora/relay"
)

func (*Handler) versions(*http.Request, relay.Caller, []byte) (any, error) {
	return relay.Versions{Relay: []string{relay.Version}}, nil
}

func (h *Handler) hello(r *http.Request, c relay.Caller, _ []byte) (any, error) {
	return h.core.Hello(r.Context(), c)
}

func (h *Handler) list(r *http.Request, c relay.Caller, _ []byte) (any, error) {
	return h.core.List(r.Context(), c, r.URL.RawQuery)
}

func (h *Handler) create(r *http.Request, c relay.Caller, body []byte) (any, error) {
	n, err := relay.ParseCreateLog(body)
	if err != nil {
		return nil, err
	}
	return h.core.Create(r.Context(), c, n)
}

func (h *Handler) closeLog(r *http.Request, c relay.Caller, _ []byte) (any, error) {
	return nil, h.core.Close(r.Context(), c, r.PathValue("log"))
}

func (h *Handler) read(r *http.Request, c relay.Caller, _ []byte) (any, error) {
	return h.core.Read(r.Context(), c, r.PathValue("log"), r.URL.RawQuery)
}

// Appends and grants leave the precedence of access and parsing errors to
// the relay, even though HTTP has already buffered the request body.
func (h *Handler) appendEntry(r *http.Request, c relay.Caller, body []byte) (any, error) {
	return h.core.Append(r.Context(), c, r.PathValue("log"), func() (relay.Append, error) { return relay.ParseAppend(body) })
}

func (h *Handler) wait(r *http.Request, c relay.Caller, body []byte) (any, error) {
	wait, err := relay.ParseWait(body)
	if err != nil {
		return nil, err
	}
	ready, err := h.core.Wait(r.Context(), c, wait, h.cfg.Draining)
	if err != nil {
		return nil, err
	}
	_, err = h.admit(r, c, true)
	return ready, err
}

func (h *Handler) access(r *http.Request, c relay.Caller, _ []byte) (any, error) {
	return h.core.Access(r.Context(), c, r.PathValue("log"))
}

func (h *Handler) grant(r *http.Request, c relay.Caller, body []byte) (any, error) {
	return nil, h.core.Grant(r.Context(), c, r.PathValue("log"), r.PathValue("account"), func() (relay.Role, error) { return relay.ParseGrant(body) })
}

func (h *Handler) remove(r *http.Request, c relay.Caller, _ []byte) (any, error) {
	return nil, h.core.Remove(r.Context(), c, r.PathValue("log"), r.PathValue("account"))
}

func (h *Handler) stock(r *http.Request, c relay.Caller, _ []byte) (any, error) {
	return h.core.Stock(r.Context(), c)
}

func (h *Handler) publish(r *http.Request, c relay.Caller, body []byte) (any, error) {
	n, err := relay.ParsePublish(body)
	if err != nil {
		return nil, err
	}
	return h.core.Publish(r.Context(), c, n)
}

func (h *Handler) take(r *http.Request, c relay.Caller, body []byte) (any, error) {
	take, err := relay.ParseTake(body)
	if err != nil {
		return nil, err
	}
	for _, key := range []RateKey{
		{Scope: TakesBy, Device: c.Device},
		{Scope: TakesOf, Org: c.Org, Device: take.Device},
	} {
		if err := h.charge(r.Context(), key); err != nil {
			return nil, err
		}
	}
	return h.core.Take(r.Context(), c, take)
}
