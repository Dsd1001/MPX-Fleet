# MPX Fleet

English · [简体中文](README.zh-CN.md)

Central management of many users, tunnels and landings. A tunnel runs over several relays at once: their bandwidth adds up, and losing one does not interrupt anything.

For a single person who enters addresses by hand, see [MPX Userspace](https://github.com/Dsd1001/mpx-userspace).

```
device                    relays (plain TCP forwarding)   exit              landings
127.0.0.1:21001 ──┬──▶ relay 1 ──┐
127.0.0.1:21002 ──┼──▶ relay 2 ──┼──▶  mpx-exit ──┬──▶ server A
                  └──▶ relay 3 ──┘                └──▶ server B
        ▲                                ▲
        └──────── panel: users, permissions, keys ────────┘
```

## Two editions

| | Provision | Xboard |
|---|---|---|
| For | those without a panel | those who run Xboard already |
| Panel | MPX Provision, with a page for users and one for administrators | a plugin for Xboard |
| Users | its own, in permission groups | the users, plans and groups of Xboard |
| Traffic limits | counted at the exit | counted by the nodes of Xboard, as before |
| Guide (Chinese) | [docs/PROVISION.zh-CN.md](docs/PROVISION.zh-CN.md) | [docs/XBOARD.zh-CN.md](docs/XBOARD.zh-CN.md) |

The exit, its install script, the [API](api/README.md) for devices and the clients are the same for both.

- **A key for each user.** Disabling, expiry, a used-up quota or another group take effect at the exit within about ten seconds, for that user only.
- **Permissions are enforced at the exit.** Users reach only the landings of their group and never see the real addresses.
- **Encrypted all the way.** Only a registered MPX Fleet client can open its configuration. A browser, a proxy app or a CDN never sees relays, keys or landings; with Xboard they get the ordinary subscription from the same link.
- **One subscription link.** Clients need no account: paste the link and tunnels and landings are kept in sync. With Xboard it is the subscription link users have already.
- **Changed in one place.** Exits and clients follow the panel by themselves, and go on with their last configuration while it cannot be reached.
- **Small.** The panel, the exit and the core are written in Rust: a few megabytes each, without dependencies.
- **No change to the system's network.** The client only opens ports on `127.0.0.1`.

## Quick start

On the server for the panel, with a domain that points to it:

```bash
curl -fsSLO https://github.com/Dsd1001/mpx-fleet/releases/latest/download/install-provision.sh
bash install-provision.sh
```

Open `https://your-domain/admin/`, create a tunnel, its relays, landings and users, then run the command shown next to the tunnel on the server that becomes the exit. Install a client from the [releases](https://github.com/Dsd1001/mpx-fleet/releases/latest) and paste the subscription link of a user, which the user finds on `https://your-domain/`.

Relays need no software of this project: any TCP forwarding to the port of the exit will do.

## Security

- Serve the panel over HTTPS. The configuration is encrypted by itself, but passwords for the panel are not.
- Tunnels are encrypted with AES-256-GCM; relays cannot read them. Between the exit and a landing the original protocol is used as it is.
- The *sync address* gives access to the keys of all users and belongs on the exit only. A *subscription link* is as good as a password.
- Only signed clients on a registered device can read a configuration. The signing key is inside the official packages, so someone who takes one apart *and* has a subscription link could still read what that user may use. Every device shows up in the panel and can be removed there.
- MPX is a protocol of its own and has not been audited by a third party.

## Development

[Building and testing](docs/BUILD.zh-CN.md) · [Using the core in another client](docs/INTEGRATION.zh-CN.md) · [Changelog](CHANGELOG.md)

[BSD 3-Clause License](LICENSE) · [Third-party software](THIRD_PARTY_NOTICES.txt) · [Reporting a vulnerability](SECURITY.md)
