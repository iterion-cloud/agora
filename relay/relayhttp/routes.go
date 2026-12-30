package relayhttp

import (
	"encoding/base64"
	"maps"
	"net/http"

	"github.com/iterion-cloud/agora/relay"
)

// Parameter is an optional query parameter and its OpenAPI schema type.
type Parameter struct {
	Name, Type, Description string
}

// Route is one registered operation. Pattern includes the mount point and
// uses ServeMux wildcards. Request and Response hold zero values of the JSON
// types, or nil when absent. A declared request body is always required.
type Route struct {
	Method, Pattern   string
	BodyLimit         int64
	Description       string
	Request, Response any
	ResponseStatus    int
	Errors            map[int]string
	Query             []Parameter
	run               func(*Handler, *http.Request, relay.Caller, []byte) (any, error)
}

const smallBody = 64 << 10

// Routes returns a fresh inventory, suitable for an enclosing host's route
// recorder, request limits and OpenAPI generator.
func (h *Handler) Routes() []Route {
	if !h.cfg.Enabled {
		return nil
	}
	prefix := h.cfg.BasePath + "/"
	const door = "It takes an Agora device token and refuses every other credential."
	refusals := func(more map[int]string) map[int]string {
		out := map[int]string{
			http.StatusBadRequest:      "The request does not follow the contract (malformed)",
			http.StatusUnauthorized:    "The device token is missing, expired, revoked or of another kind (token_refused)",
			http.StatusForbidden:       "Agora is not enabled for the device's organisation (not_enabled)",
			http.StatusTooManyRequests: "A rate is exceeded: setting names it, and Retry-After says when to ask again (rate_exceeded)",
		}
		maps.Copy(out, more)
		return out
	}
	const (
		unknownLog = "There is no such log, or the account may not read it: the answer is the same (unknown_log)"
		notAllowed = "Agora is not enabled for the device's organisation (not_enabled), or the account may not do this (not_allowed)"
		tooLarge   = "The body is larger than an entry may be: setting names the ceiling (entry_too_large)"
		volume     = "The organisation, or the account in the directory, keeps as much as it may: setting names the ceiling (volume_exceeded)"
		reused     = "The same request came before with another content (request_reused)"
	)
	logs, log, packages := prefix+"v0/logs", prefix+"v0/logs/{log}", prefix+"v0/key-packages"
	routes := []Route{
		{Method: "GET", Pattern: prefix + "versions", run: (*Handler).versions,
			Response: relay.Versions{}, Errors: refusals(nil),
			Description: "The versions of the relay contract this server speaks. " + door,
		},
		{Method: "GET", Pattern: prefix + "v0/relay", run: (*Handler).hello,
			Response: relay.Hello{}, Errors: refusals(nil),
			Description: "The account and the device of the token, the log that is the organisation's directory, and the limits of this relay. " + door,
		},
		{Method: "GET", Pattern: logs, run: (*Handler).list,
			Response: relay.Logs{}, Errors: refusals(map[int]string{http.StatusForbidden: notAllowed}),
			Query:       []Parameter{{Name: "all", Description: "true lists every log of the organisation, for its administrators alone.", Type: "boolean"}},
			Description: "The logs the account can read. " + door,
		},
		{Method: "POST", Pattern: logs, run: (*Handler).create,
			Request: relay.CreateLog{}, Response: relay.LogView{},
			Errors:      refusals(map[int]string{http.StatusConflict: reused, http.StatusInsufficientStorage: volume}),
			Description: "Create a log, whose first administrator is the account. The same request answers the same log. " + door,
		},
		{Method: "DELETE", Pattern: log, run: (*Handler).closeLog,
			ResponseStatus: http.StatusNoContent,
			Errors:         refusals(map[int]string{http.StatusForbidden: notAllowed, http.StatusNotFound: unknownLog}),
			Description:    "Close a log for good, as an administrator of it or of the organisation. What it holds stays readable until it is emptied. " + door,
		},
		{Method: "GET", Pattern: log + "/entries", run: (*Handler).read,
			Response: relay.Page{}, Errors: refusals(map[int]string{http.StatusNotFound: unknownLog}),
			Query:       []Parameter{{Name: "after", Description: "The number the page starts after, 0 by default.", Type: "integer"}},
			Description: "The entries after a number, in order and without a gap: at most 256 of them and 8 MiB. last is where the log ends. " + door,
		},
		{Method: "POST", Pattern: log + "/entries", run: (*Handler).appendEntry,
			Request: relay.Append{}, Response: relay.Appended{},
			Errors: refusals(map[int]string{
				http.StatusNotFound: unknownLog, http.StatusRequestEntityTooLarge: tooLarge, http.StatusInsufficientStorage: volume,
				http.StatusConflict: "The same request came before with another content (request_reused), a group change came after the position a note cites (stale_note, with last_change), or the log is closed (log_closed)",
			}),
			Description: "Append an entry and answer its number. The same request answers the number it got first. " + door,
		},
		{Method: "POST", Pattern: prefix + "v0/wait", run: (*Handler).wait,
			Request: relay.Wait{}, Response: relay.Ready{},
			Errors:      refusals(map[int]string{http.StatusServiceUnavailable: "The server is about to stop: ask again (draining)"}),
			Description: "Wait until one of up to 256 logs has another last number than the one given, or cannot be read, and answer every log in that case. Both fields are empty when nothing happened in time, or when the server is about to stop. " + door,
		},
		{Method: "GET", Pattern: log + "/access", run: (*Handler).access,
			Response: relay.Access{}, Errors: refusals(map[int]string{http.StatusForbidden: notAllowed, http.StatusNotFound: unknownLog}),
			Description: "The access list of a log. " + door,
		},
		{Method: "PUT", Pattern: log + "/access/{account}", run: (*Handler).grant,
			Request: relay.Grant{}, ResponseStatus: http.StatusNoContent,
			Errors:      refusals(map[int]string{http.StatusForbidden: notAllowed, http.StatusNotFound: unknownLog}),
			Description: "Put an account of the organisation on the access list of a log. " + door,
		},
		{Method: "DELETE", Pattern: log + "/access/{account}", run: (*Handler).remove,
			ResponseStatus: http.StatusNoContent,
			Errors:         refusals(map[int]string{http.StatusForbidden: notAllowed, http.StatusNotFound: unknownLog}),
			Description:    "Take an account off the access list of a log. " + door,
		},
		{Method: "GET", Pattern: packages, run: (*Handler).stock,
			Response: relay.Stock{}, Errors: refusals(nil),
			Description: "What is left of the key packages this device published. " + door,
		},
		{Method: "POST", Pattern: packages, run: (*Handler).publish,
			Request: relay.Publish{}, Response: relay.Stock{},
			Errors:      refusals(map[int]string{http.StatusRequestEntityTooLarge: tooLarge, http.StatusInsufficientStorage: volume}),
			Description: "Publish up to 64 key packages of this device. One published twice counts once, by its bytes. " + door,
		},
		{Method: "POST", Pattern: packages + "/take", run: (*Handler).take,
			Request: relay.Take{}, Response: relay.Taken{},
			Errors: refusals(map[int]string{
				http.StatusNotFound: "There is no such device in the organisation (unknown_device), or it has no package left (no_key_package)",
				http.StatusConflict: reused, http.StatusInsufficientStorage: volume,
			}),
			Description: "Take a key package of a device: an ordinary one is handed out once, then the last-resort one each time. " + door,
		},
	}

	// Two operations carry payloads. Allow for padded base64 plus the same
	// space as any other request for the surrounding JSON.
	payloadBody := smallBody + int64(base64.StdEncoding.EncodedLen(int(h.cfg.Limits.EntryBytes)))
	for i := range routes {
		route := &routes[i]
		if route.ResponseStatus == 0 {
			route.ResponseStatus = http.StatusOK
		}
		switch route.Request.(type) {
		case relay.Append, relay.Publish:
			route.BodyLimit = payloadBody
		default:
			route.BodyLimit = smallBody
		}
	}
	return routes
}
