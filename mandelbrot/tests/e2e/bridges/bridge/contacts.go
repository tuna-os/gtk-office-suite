package connector

// Test-only overlay, copied into beeper/dummybridge by bridge/Dockerfile.
//
// The upstream dummy connector does not list contacts, so the provisioning
// API answers GET /v3/contacts with M_UNRECOGNIZED. The e2e stack needs a
// bridge that does, to prove the client parses a real contact list.

import (
	"context"

	"maunium.net/go/mautrix/bridgev2"
	"maunium.net/go/mautrix/bridgev2/networkid"
)

var _ bridgev2.ContactListingNetworkAPI = (*DummyClient)(nil)

// GetContactList returns two fixed contacts.
func (dc *DummyClient) GetContactList(ctx context.Context) ([]*bridgev2.ResolveIdentifierResponse, error) {
	var out []*bridgev2.ResolveIdentifierResponse
	for _, id := range []string{"alice", "bob"} {
		ghost, err := dc.UserLogin.Bridge.GetGhostByID(ctx, networkid.UserID(id))
		if err != nil {
			return nil, err
		}
		info, _ := dc.GetUserInfo(ctx, ghost)
		out = append(out, &bridgev2.ResolveIdentifierResponse{
			Ghost:    ghost,
			UserID:   networkid.UserID(id),
			UserInfo: info,
		})
	}
	return out, nil
}
