//! An encrypted connection between two devices that know each other's key: TLS 1.3 (rustls) with
//! the bare keys of both sides (RFC 7250) in place of certificates. Each accepts the one key it
//! expects and nothing else, so there is nobody to trust, and nothing that expires.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::ops::DerefMut;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{AlwaysResolvesClientRawPublicKeys, Resumption};
use rustls::crypto::{CryptoProvider, verify_tls13_signature_with_raw_key};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::{AlwaysResolvesServerRawPublicKeys, NoServerSessionStorage};
use rustls::sign::CertifiedKey;
use rustls::version::TLS13;
use rustls::{
    AlertDescription, CertificateError, ClientConfig, ClientConnection, ConnectionCommon, DigitallySignedStruct, DistinguishedName, Error, ServerConfig,
    ServerConnection, SideData, SignatureScheme, StreamOwned,
};

use crate::key::{Identity, Key};

/// How long to wait for the other side.
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    /// For it to answer at all.
    pub connect: Duration,
    /// For both to have proved who they are.
    pub greet: Duration,
    /// Without a word, later on. (Who has nothing to say for long says that it's still there.)
    pub silence: Duration,
    /// For a pairing code to be used.
    pub code: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Patience { connect: Duration::from_secs(4), greet: Duration::from_secs(10), silence: Duration::from_secs(60), code: Duration::from_secs(5 * 60) }
    }
}

/// Nothing answers at that address.
#[derive(Debug, thiserror::Error)]
#[error("the phone can't be reached")]
pub struct Unreachable;

/// Something is there, but it ended the connection before saying anything. A phone that isn't
/// paired does that.
#[derive(Debug, thiserror::Error)]
#[error("the other device hung up")]
pub struct HungUp;

/// The other device isn't the one it should be, or doesn't think so of this one.
#[derive(Debug, thiserror::Error)]
pub enum NotPaired {
    #[error("another device answered, not the one that was paired")]
    Other,
    #[error("the other device doesn't know this one (any more): pair them again")]
    Refused,
}

/// Takes the one key it knows.
#[derive(Debug)]
struct Only {
    key: Vec<u8>,
    provider: Arc<CryptoProvider>,
}

impl Only {
    fn check(&self, shown: &CertificateDer) -> Result<(), Error> {
        if shown.as_ref() == self.key { Ok(()) } else { Err(CertificateError::ApplicationVerificationFailure.into()) }
    }

    fn check_signature(&self, message: &[u8], shown: &CertificateDer, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.check(shown)?;
        verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(shown.as_ref()),
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }
}

fn no_tls12() -> Result<HandshakeSignatureValid, Error> {
    Err(Error::General("only TLS 1.3 is used".into()))
}

impl ServerCertVerifier for Only {
    fn verify_server_cert(&self, shown: &CertificateDer, _: &[CertificateDer], _: &ServerName, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, Error> {
        self.check(shown).map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        no_tls12()
    }

    fn verify_tls13_signature(&self, message: &[u8], shown: &CertificateDer, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.check_signature(message, shown, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for Only {
    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(&self, shown: &CertificateDer, _: &[CertificateDer], _: UnixTime) -> Result<ClientCertVerified, Error> {
        self.check(shown).map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        no_tls12()
    }

    fn verify_tls13_signature(&self, message: &[u8], shown: &CertificateDer, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.check_signature(message, shown, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// What both sides set up with: the library behind rustls, this device's key, the other's.
type Parts = (Arc<CryptoProvider>, Arc<CertifiedKey>, Arc<Only>);

fn parts(me: &Identity, them: &Key) -> Result<Parts, Error> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let secret = provider.key_provider.load_private_key(PrivatePkcs8KeyDer::from(me.der()).into())?;
    let mine = Arc::new(CertifiedKey::new(vec![CertificateDer::from(me.key().der())], secret));
    let only = Arc::new(Only { key: them.der(), provider: provider.clone() });
    Ok((provider, mine, only))
}

// Neither side remembers a connection to shorten the next one: each time, both prove who they are.

fn client_config(me: &Identity, them: &Key) -> Result<ClientConfig, Error> {
    let (provider, mine, only) = parts(me, them)?;
    let mut c = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(only)
        .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(mine)));
    c.resumption = Resumption::disabled();
    c.enable_sni = false;
    Ok(c)
}

fn server_config(me: &Identity, them: &Key) -> Result<ServerConfig, Error> {
    let (provider, mine, only) = parts(me, them)?;
    let mut c = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])?
        .with_client_cert_verifier(only)
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(mine)));
    c.session_storage = Arc::new(NoServerSessionStorage {});
    c.send_tls13_tickets = 0;
    Ok(c)
}

/// An encrypted connection. Reading and writing give up after a long silence.
pub struct Secure<C, D>(StreamOwned<C, TcpStream>)
where
    C: DerefMut<Target = ConnectionCommon<D>>,
    D: SideData;

pub type ToPhone = Secure<ClientConnection, rustls::client::ClientConnectionData>;
pub type ToComputer = Secure<ServerConnection, rustls::server::ServerConnectionData>;

/// Connect to the device with the key `them`.
pub fn connect(at: SocketAddr, me: &Identity, them: &Key, patience: &Patience) -> anyhow::Result<ToPhone> {
    connect_with(at, me, them, patience, &|_| ())
}

/// `opened` gets the connection before the two say who they are, which can take a while.
pub(crate) fn connect_with(at: SocketAddr, me: &Identity, them: &Key, patience: &Patience, opened: &dyn Fn(&TcpStream)) -> anyhow::Result<ToPhone> {
    let sock = TcpStream::connect_timeout(&at, patience.connect).map_err(|e| {
        tracing::debug!("{at}: {e}");
        Unreachable
    })?;
    opened(&sock);
    // No SNI is sent: the name is only there because rustls wants one.
    let conn = ClientConnection::new(Arc::new(client_config(me, them)?), ServerName::try_from("vinile.invalid")?)?;
    Secure(StreamOwned::new(conn, sock)).greet(patience)
}

/// Answer a connection, which has to come from the device with the key `them`.
pub fn accept(sock: TcpStream, me: &Identity, them: &Key, patience: &Patience) -> anyhow::Result<ToComputer> {
    let conn = ServerConnection::new(Arc::new(server_config(me, them)?))?;
    Secure(StreamOwned::new(conn, sock)).greet(patience)
}

impl<C, D> Secure<C, D>
where
    C: DerefMut<Target = ConnectionCommon<D>>,
    D: SideData,
{
    /// Both prove who they are. (Not with rustls' own loop: someone who sends a byte now and
    /// then would keep that going for ever.)
    fn greet(mut self, patience: &Patience) -> anyhow::Result<Self> {
        let until = Instant::now() + patience.greet;
        let StreamOwned { conn, sock } = &mut self.0;
        sock.set_nodelay(true)?;
        // Who closes with something unread resets the connection: that is hanging up, too.
        let mut heard = false;
        let gone = |e: io::Error, heard: bool| -> anyhow::Error {
            use io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset};
            if !heard && matches!(e.kind(), BrokenPipe | ConnectionAborted | ConnectionReset) { HungUp.into() } else { plain(e).into() }
        };
        while conn.is_handshaking() || conn.wants_write() {
            let left = until.saturating_duration_since(Instant::now());
            anyhow::ensure!(!left.is_zero(), "the other device took too long to say who it is");
            sock.set_read_timeout(Some(left))?;
            sock.set_write_timeout(Some(left))?;
            if conn.wants_write() {
                conn.write_tls(sock).map_err(|e| gone(e, heard))?;
                continue;
            }
            anyhow::ensure!(conn.read_tls(sock).map_err(|e| gone(e, heard))? > 0, HungUp);
            heard = true;
            if let Err(e) = conn.process_new_packets() {
                // It is told why, when this is dropped.
                return Err(match e {
                    Error::InvalidCertificate(_) => NotPaired::Other.into(),
                    e => plain(io::Error::new(io::ErrorKind::InvalidData, e)).into(),
                });
            }
        }
        sock.set_read_timeout(Some(patience.silence))?;
        sock.set_write_timeout(Some(patience.silence))?;
        Ok(self)
    }
}

/// The other device turned this one away. (It says so once the connection is open.)
pub(crate) fn refused(e: &anyhow::Error) -> bool {
    let io = e.downcast_ref::<io::Error>().and_then(|e| e.get_ref());
    matches!(io.and_then(|e| e.downcast_ref()), Some(NotPaired::Refused))
}

/// An error in the words of this program.
fn plain(e: io::Error) -> io::Error {
    if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) {
        return io::Error::new(io::ErrorKind::TimedOut, "the other device stopped answering");
    }
    match e.get_ref().and_then(|r| r.downcast_ref()) {
        Some(Error::AlertReceived(AlertDescription::AccessDenied | AlertDescription::CertificateUnknown | AlertDescription::BadCertificate)) => {
            io::Error::new(io::ErrorKind::PermissionDenied, NotPaired::Refused)
        }
        _ => e,
    }
}

impl<C, D> Read for Secure<C, D>
where
    C: DerefMut<Target = ConnectionCommon<D>>,
    D: SideData,
{
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf).map_err(plain)
    }
}

impl<C, D> Write for Secure<C, D>
where
    C: DerefMut<Target = ConnectionCommon<D>>,
    D: SideData,
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf).map_err(plain)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush().map_err(plain)
    }
}

/// Hang up so that the last thing said still arrives: closing with something unread would throw
/// it away on the other side too.
impl<C, D> Drop for Secure<C, D>
where
    C: DerefMut<Target = ConnectionCommon<D>>,
    D: SideData,
{
    fn drop(&mut self) {
        let StreamOwned { conn, sock } = &mut self.0;
        conn.send_close_notify();
        let _ = sock.set_write_timeout(Some(Duration::from_secs(1)));
        while conn.wants_write() {
            if conn.write_tls(sock).is_err() {
                return;
            }
        }
        let until = Instant::now() + Duration::from_secs(1);
        if sock.shutdown(Shutdown::Write).is_err() || sock.set_read_timeout(Some(Duration::from_millis(500))).is_err() {
            return;
        }
        let mut rest = [0; 16 * 1024];
        while Instant::now() < until && matches!(sock.read(&mut rest), Ok(n) if n > 0) {}
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    const QUICK: Patience =
        Patience { connect: Duration::from_secs(2), greet: Duration::from_secs(2), silence: Duration::from_secs(2), code: Duration::from_secs(2) };

    /// Who shows the public key of `shown` but has the secret one of `has`.
    fn liar(shown: &Identity, has: &Identity) -> Arc<CertifiedKey> {
        let secret = rustls::crypto::ring::default_provider().key_provider.load_private_key(PrivatePkcs8KeyDer::from(has.der()).into()).unwrap();
        Arc::new(CertifiedKey::new(vec![CertificateDer::from(shown.key().der())], secret))
    }

    /// Say something on one side and hear it on the other.
    fn talk(client: ClientConfig, server: ServerConfig) -> (anyhow::Result<()>, anyhow::Result<[u8; 5]>) {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = door.local_addr().unwrap();
        std::thread::scope(|s| {
            let heard = s.spawn(move || {
                let conn = ServerConnection::new(Arc::new(server))?;
                let mut c = Secure(StreamOwned::new(conn, door.accept()?.0)).greet(&QUICK)?;
                let mut said = [0; 5];
                c.read_exact(&mut said)?;
                c.write_all(b"yes")?;
                Ok(said)
            });
            let say = || -> anyhow::Result<()> {
                let conn = ClientConnection::new(Arc::new(client), ServerName::try_from("vinile.invalid")?)?;
                let mut c = Secure(StreamOwned::new(conn, TcpStream::connect(at)?)).greet(&QUICK)?;
                c.write_all(b"hello")?;
                c.read_exact(&mut [0; 3])?;
                Ok(())
            };
            (say(), heard.join().unwrap())
        })
    }

    #[test]
    fn both_have_to_prove_their_key() {
        let [computer, phone, thief] = [(); 3].map(|()| Identity::new().unwrap());
        let client = || client_config(&computer, &phone.key()).unwrap();
        let server = || server_config(&phone, &computer.key()).unwrap();
        let (said, heard) = talk(client(), server());
        said.unwrap();
        assert_eq!(&heard.unwrap(), b"hello");

        // The right public key, which is no secret, and not the other one.
        let mut false_computer = client();
        false_computer.client_auth_cert_resolver = Arc::new(AlwaysResolvesClientRawPublicKeys::new(liar(&computer, &thief)));
        let (said, heard) = talk(false_computer, server());
        assert!(said.is_err() && heard.is_err());
        let mut false_phone = server();
        false_phone.cert_resolver = Arc::new(AlwaysResolvesServerRawPublicKeys::new(liar(&phone, &thief)));
        let (said, heard) = talk(client(), false_phone);
        assert!(said.is_err() && heard.is_err());
        // (The liar itself works, with the right secret.)
        let mut honest = client();
        honest.client_auth_cert_resolver = Arc::new(AlwaysResolvesClientRawPublicKeys::new(liar(&computer, &computer)));
        assert!(talk(honest, server()).0.is_ok());

        // Keys of its own, and none at all.
        let (said, heard) = talk(client_config(&thief, &phone.key()).unwrap(), server());
        assert!(said.is_err() && heard.is_err());
        let mut nameless = client();
        nameless.client_auth_cert_resolver = Arc::new(Nobody);
        let (said, heard) = talk(nameless, server());
        assert!(said.is_err() && heard.is_err());
    }

    #[derive(Debug)]
    struct Nobody;

    impl rustls::client::ResolvesClientCert for Nobody {
        fn resolve(&self, _: &[&[u8]], _: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
            None
        }

        fn only_raw_public_keys(&self) -> bool {
            true
        }

        fn has_certs(&self) -> bool {
            true
        }
    }
}
