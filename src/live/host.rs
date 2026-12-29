// SPDX-License-Identifier: MPL-2.0
//! TLS configuration and private, seat-bound join capabilities for self-hosted games.
use super::gateway::{Access, Gateway};
use super::{control::Control, journal::Session, player::Roster, state::State};
use super::{endpoint, tls};
use crate::net::token;
use anyhow::{Context, Result, ensure};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    io::Write,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener},
    os::unix::fs::OpenOptionsExt,
    os::unix::net::UnixStream,
    path::PathBuf,
};

#[derive(clap::Args)]
pub struct HostOptions {
    #[arg(skip)]
    pub copy_invite: bool,
    /// Only temporary browser play creates a plaintext listener.
    #[arg(skip)]
    pub(super) browser_lan: Option<TcpListener>,
    /// Serve a private local browser link for the host as well as the TLS room.
    #[arg(long, conflicts_with_all = ["pool", "cert"])]
    pub play: bool,
    /// Local player's zero-based seat for --play. Defaults to 0.
    #[arg(long, requires = "play", value_parser = clap::value_parser!(u8).range(0..128))]
    pub seat: Option<u8>,
    /// Stop gracefully when the managing process closes stdin. Use with a pipe.
    #[arg(long)]
    pub stop_on_eof: bool,
    #[command(flatten)]
    pub limits: crate::process::worker::Limits,
    /// Require a signed export from this trusted developer ID before running code.
    #[arg(long)]
    pub developer: Option<String>,
    /// Require exactly this signed build, including the game manifest and client assets.
    #[arg(long)]
    pub release_id: Option<String>,
    /// Pin the HTTPS site allowed to open browser sockets. Disable local page delivery.
    #[arg(long, requires="cert", value_parser=client_origin)]
    pub client_origin: Option<String>,
    /// Require a player certificate per enrolled seat from DIR/0.pem, DIR/1.pem, etc.
    #[arg(long, conflicts_with = "pool")]
    roster: Option<PathBuf>,
    /// Create or reopen a private directory with durable seats, TLS identity and game journal.
    #[arg(long,conflicts_with_all=["journal","resume_from","invites"])]
    pub state: Option<PathBuf>,
    /// Reserve seats on demand via robio match instead of pre-generating invitations.
    #[arg(long, conflicts_with = "resume_from")]
    pub pool: bool,
    /// Share one group invitation. Supplied TLS certificates enable a browser link.
    #[arg(long, requires="state", conflicts_with_all=["pool","roster"])]
    pub drop_in: bool,
    /// Interleaved teams in a seat pool. Team = seat number modulo team count.
    #[arg(long,value_parser=clap::value_parser!(u8).range(1..=128))]
    pub teams: Option<u8>,
    /// Choose the private IPv4 interface automatically. Use --bind if ambiguous.
    #[arg(long, conflicts_with = "bind")]
    lan: bool,
    /// Specific interface address. Defaults to 127.0.0.1.
    #[arg(long)]
    bind: Option<IpAddr>,
    /// Reachable IP:PORT for players behind an existing TCP forward. Does not change the listener.
    #[arg(long,value_name="IP:PORT", conflicts_with_all=["domain","advertise_port"])]
    advertise: Option<SocketAddr>,
    /// Player-facing port for an existing TCP forward. Keeps the same IP or --domain.
    #[arg(long,value_parser=clap::value_parser!(u16).range(1..))]
    advertise_port: Option<u16>,
    /// Advertised DNS name for a supplied certificate.
    #[arg(long, requires = "cert")]
    domain: Option<String>,
    /// PEM certificate chain, leaf first.
    #[arg(long, requires = "key")]
    cert: Option<PathBuf>,
    /// PEM private key with owner-only permissions.
    #[arg(long, requires = "cert")]
    key: Option<PathBuf>,
    /// On restart, authorize replacing this durable room's previous leaf SHA-256.
    #[arg(long, requires_all = ["state","cert"],value_name="PREVIOUS_SHA256")]
    renew_tls_from: Option<String>,
    /// Write private seat links to a new file. Defaults to a random temporary file.
    #[arg(long)]
    invites: Option<PathBuf>,
    /// Close a silent connection after a WebSocket ping goes unanswered.
    #[arg(long,default_value_t=60,value_parser=clap::value_parser!(u64).range(4..=3600))]
    pub idle_timeout_secs: u64,
    /// Lifetime of unclaimed links. Active seats may still resume.
    #[arg(long,default_value_t=900,value_parser=clap::value_parser!(u64).range(1..=86400))]
    invite_ttl_secs: u64,
}

fn lan_interface() -> Result<IpAddr> {
    use nix::net::if_::InterfaceFlags;
    let mut ips = Vec::new();
    for i in nix::ifaddrs::getifaddrs()? {
        if i.flags.contains(InterfaceFlags::IFF_UP)
            && !i
                .flags
                .intersects(InterfaceFlags::IFF_LOOPBACK | InterfaceFlags::IFF_POINTOPOINT)
            && let Some(addr) = i.address.as_ref().and_then(|a| a.as_sockaddr_in())
            && addr.ip().is_private()
        {
            ips.push(IpAddr::V4(addr.ip()));
        }
    }
    ips.sort();
    ips.dedup();
    ensure!(
        ips.len() == 1,
        "expected one private IPv4 interface, found {ips:?}. Choose --bind IP"
    );
    Ok(ips[0])
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub struct Identity {
    loaded: tls::Loaded,
    source: Option<tls::Source>,
    listen: SocketAddr,
    advertised: SocketAddr,
    pub development_cert: Option<String>,
    pub(super) roster: Option<Roster>,
    pub(super) state: Option<State>,
}

fn client_origin(value: &str) -> Result<String> {
    crate::deploy::authority(value)?;
    Ok(value.to_owned())
}

impl HostOptions {
    pub fn private_game(
        state: PathBuf,
        bind: Option<Ipv4Addr>,
        teams: bool,
        browser_port: Option<u16>,
    ) -> Result<Self> {
        if let Some(ip) = bind {
            ensure!(
                ip.is_private() || ip.is_loopback(),
                "choose a private IPv4 address. Use robio host for self-hosting."
            );
        }
        // Keep the operator and host seat on loopback. Only the guest
        // gateway is reachable on the selected LAN interface.
        let (browser_lan, bind) = if let Some(port) = browser_port {
            let ip = match bind {
                Some(ip) => IpAddr::V4(ip),
                None => lan_interface()?,
            };
            let listener = TcpListener::bind((ip, port))
                .with_context(|| format!("cannot listen on {ip}:{port}. Choose the host's private Wi-Fi address with --bind and an available --port"))?;
            (Some(listener), Some(Ipv4Addr::LOCALHOST))
        } else {
            (None, bind)
        };
        Ok(Self {
            browser_lan,
            copy_invite: false,
            play: true,
            seat: None,
            stop_on_eof: false,
            limits: Default::default(),
            developer: None,
            release_id: None,
            client_origin: None,
            roster: None,
            state: Some(state),
            pool: false,
            drop_in: true,
            teams: teams.then_some(2),
            lan: bind.is_none(),
            bind: bind.map(IpAddr::V4),
            advertise: None,
            advertise_port: None,
            domain: None,
            cert: None,
            key: None,
            renew_tls_from: None,
            invites: None,
            idle_timeout_secs: 60,
            invite_ttl_secs: 900,
        })
    }

    pub fn browser_group(&self) -> bool {
        self.drop_in && self.cert.is_some()
    }

    pub fn listen(&self, port: u16, seats: u8) -> Result<(TcpListener, String, Identity)> {
        let ip = if self.lan {
            lan_interface()?
        } else {
            self.bind.unwrap_or(Ipv4Addr::LOCALHOST.into())
        };
        ensure!(
            !ip.is_unspecified() && !ip.is_multicast(),
            "bind one specific unicast address"
        );
        if let Some(addr) = self.advertise {
            endpoint::validate(addr)?;
        }
        let advertised_ip = self.advertise.map_or(ip, |addr| addr.ip());
        let name = if let Some(domain) = &self.domain {
            rustls::pki_types::DnsName::try_from(domain.as_str()).context("invalid --domain")?;
            ensure!(
                domain
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-'),
                "invalid DNS name"
            );
            domain.to_ascii_lowercase()
        } else {
            advertised_ip.to_string()
        };
        let teams = (self.pool || self.drop_in).then_some(self.teams.unwrap_or(1));
        let saved = self
            .state
            .as_ref()
            .map(|path| State::load(path, ip, port))
            .transpose()?
            .flatten();
        let port = saved.as_ref().map_or(port, |s| s.profile.port);
        if let Some(state) = &saved {
            ensure!(
                state.profile.drop_in.is_some() == self.drop_in,
                "restore with the original --drop-in setting"
            );
            if let Some(pass) = &state.profile.drop_in {
                ensure!(
                    !self.play || pass.local == Some(self.seat.unwrap_or(0)),
                    "drop-in room requires its original local player seat. Omit --play for a dedicated host"
                );
            }
            ensure!(
                state.profile.teams == teams,
                "restore with the original --pool and --teams settings"
            );
            ensure!(
                state.profile.certificate.is_some() == self.cert.is_none(),
                "restore with the original TLS configuration"
            );
        }
        let roster = self
            .roster
            .as_deref()
            .map(|dir| Roster::load(dir, seats))
            .transpose()?;
        if self.play
            && let Some(roster) = &roster
        {
            // Fail before initializing the game, journal or new state directory.
            let expected = roster.ids()[usize::from(self.seat.unwrap_or(0))]
                .as_deref()
                .context("local seat missing from roster")?;
            super::player::credentials(expected)?;
        }
        ensure!(
            self.renew_tls_from.is_none() || saved.is_some(),
            "--renew-tls-from requires an existing room"
        );
        let verifier = roster.as_ref().map(|r| r.verifier.clone());
        let (loaded, source, pem, generated) =
            if let (Some(cert), Some(key)) = (&self.cert, &self.key) {
                let source = tls::Source {
                    cert: cert.clone(),
                    key: key.clone(),
                    name: name.clone(),
                    verifier,
                };
                (source.load()?, Some(source), None, None)
            } else {
                let (chain, key, pem) = {
                    ensure!(
                        endpoint::local(ip),
                        "public bind addresses require --cert and --key"
                    );
                    if let Some(state) = &saved {
                        let pem = state
                            .profile
                            .certificate
                            .clone()
                            .context("missing certificate")?;
                        let key = state
                            .profile
                            .private_der
                            .clone()
                            .context("missing room key")?;
                        (
                            vec![CertificateDer::from_pem_slice(pem.as_bytes())?],
                            PrivateKeyDer::Pkcs8(key.into()),
                            Some(pem),
                        )
                    } else {
                        let generated = rcgen::generate_simple_self_signed(vec![name.clone()])?;
                        (
                            vec![generated.cert.der().clone()],
                            PrivateKeyDer::Pkcs8(generated.signing_key.serialize_der().into()),
                            Some(generated.cert.pem()),
                        )
                    }
                };
                let generated = if self.state.is_some() && saved.is_none() {
                    pem.as_ref()
                        .map(|text| (text.clone(), key.secret_der().to_vec()))
                } else {
                    None
                };
                (
                    tls::prepare(chain, key, &name, verifier)?,
                    None,
                    pem,
                    generated,
                )
            };
        let listener = TcpListener::bind((ip, port)).context("binding host interface")?;
        let listen = listener.local_addr()?;
        let advertised = self
            .advertise
            .unwrap_or_else(|| SocketAddr::new(ip, self.advertise_port.unwrap_or(listen.port())));
        let authority = if self.domain.is_some() {
            if advertised.port() == 443 {
                name
            } else {
                format!("{name}:{}", advertised.port())
            }
        } else {
            endpoint::authority(advertised)
        };
        let state = if let Some(state) = saved {
            ensure!(
                authority == state.profile.authority,
                "durable room requires its original TLS address"
            );
            Some(state)
        } else if let Some(dir) = &self.state {
            Some(State::create(
                dir,
                listener.local_addr()?,
                authority.clone(),
                loaded.fingerprint.clone(),
                generated,
                self.invite_ttl_secs,
                (
                    teams,
                    if self.drop_in {
                        Some(super::state::DropIn {
                            until: super::state::millis()? + self.invite_ttl_secs * 1000,
                            local: self.play.then_some(self.seat.unwrap_or(0)),
                        })
                    } else {
                        None
                    },
                ),
            )?)
        } else {
            None
        };
        Ok((
            listener,
            authority,
            Identity {
                loaded,
                source,
                listen,
                advertised,
                development_cert: pem,
                roster,
                state,
            },
        ))
    }

    pub(super) fn configure(
        &self,
        g: &mut Gateway,
        identity: Identity,
        seats: u8,
        wake: UnixStream,
        game: &mut Session<'_>,
    ) -> Result<(Control, Value)> {
        let loaded = identity.loaded;
        let live = tls::Live::new(loaded.config);
        let renewed = game.check_tls(&loaded.fingerprint, self.renew_tls_from.as_deref())?;
        let path = game
            .state
            .as_ref()
            .map(State::operator_path)
            .or_else(|| self.invites.clone())
            .unwrap_or(std::env::temp_dir().join(format!("robio-{}.json", hex(&token()?))));
        let base = self
            .client_origin
            .clone()
            .unwrap_or_else(|| format!("https://{}", g.authority));
        let browser = g.page.is_some() || self.client_origin.is_some();
        let url = format!("wss://{}/play", g.authority);
        let player_ids = identity.roster.as_ref().map(Roster::ids);
        let enrolled = player_ids.map(|ids| ids.iter().flatten().count());
        let first_seat = player_ids.and_then(|ids| ids.iter().position(Option::is_some));
        let contract = g.contract.context("missing host contract")?;
        let expected_host = (identity.development_cert.is_some()
            && !endpoint::local(identity.advertised.ip()))
        .then_some(identity.advertised);
        let info = json!({"listenAddress":identity.listen,"forwarded":identity.listen != identity.advertised,"expectedHost":expected_host,
            "stateId":game.state.as_ref().map(|s|hex(&s.binding)),"protocol":g.protocol,"contractId":contract.hex(),"requireContract":contract.required,"url":url,"origin":browser.then_some(&base),"players":player_ids,
            "certificateSha256":loaded.fingerprint,"certificateExpiresAt":loaded.expires,"developmentCertificatePem":identity.development_cert});
        let browser_group = self.browser_group();
        let guest_wake = if self.drop_in {
            Some(wake.try_clone()?)
        } else {
            None
        };
        let (mut control, bundle) = Control::start(
            seats,
            self.invite_ttl_secs,
            (self.pool || self.drop_in).then_some(self.teams.unwrap_or(1)),
            info,
            wake,
            game,
            identity
                .source
                .filter(|_| game.state.is_some())
                .map(|source| (source, live.clone())),
        )?;
        let expires = &bundle["expiresAt"];
        if let Some(wake) = guest_wake {
            g.drop_in = Some(control.enable_drop_in(game, wake)?);
        }
        if let Some(state) = &game.state {
            state.save_operator(&serde_json::to_vec_pretty(&bundle)?)?;
        } else {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .with_context(|| {
                    format!(
                        "creating private invitations at {} (choose a new path)",
                        path.display()
                    )
                })?;
            file.write_all(&serde_json::to_vec_pretty(&bundle)?)?;
            file.sync_all()?;
        }
        g.access = Access::Invites(control.permissions.clone());
        g.tls = Some(live);
        g.roster = identity.roster;
        Ok((
            control,
            json!({"listenAddress":identity.listen,"forwarded":identity.listen != identity.advertised,"expectedHost":expected_host,
            "tlsReloadable":self.state.is_some() && self.cert.is_some(),"tlsRenewed":renewed,"durableSeats":game.state.is_some(),"reopened":game.state.as_ref().is_some_and(|s|s.restoring),"stateDirectory":self.state,"url":url,"origin":base,"certificateSha256":loaded.fingerprint,"certificateExpiresAt":loaded.expires,
            "developmentCertificate":identity.development_cert.is_some(),"invitesFile":path.canonicalize()?,
            "roster":enrolled.is_some(),"enrolled":enrolled,"firstEnrolledSeat":first_seat,"dropIn":self.drop_in,"browserGroup":browser_group,"dropInPaused":game.drop_in_paused(),"dropInExpiresAt":game.state.as_ref().and_then(|s|s.profile.drop_in.as_ref()).map(|d|d.until/1000),"pool":self.pool || self.drop_in,"teams":bundle["teams"],"expiresAt":expires,"browserClient":browser}),
        ))
    }
}
