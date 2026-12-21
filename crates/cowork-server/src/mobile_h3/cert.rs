use std::path::{Path, PathBuf};

use chrono::{NaiveDate, SecondsFormat, TimeZone, Utc};
use cowork_config::{ensure_private_dir_sync, write_text_file_atomic};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use rcgen::{
    CertificateParams, DnType, IsCa, KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, SerialNumber,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use crate::mobile_h3::pairing_store::read_regular_file_bounded;

const CERT_COMMON_NAME: &str = "Cowork Mobile Pairing";
const MOBILE_PAIRING_DIRNAME: &str = "mobile-pairing";
const TLS_CERT_FILE_NAME: &str = "tls-cert.pem";
const TLS_KEY_FILE_NAME: &str = "tls-key.pem";
const LISTENER_CONFIG_FILE_NAME: &str = "listener.json";
const MAX_PEM_FILE_BYTES: u64 = 1024 * 1024;
const MAX_LISTENER_CONFIG_BYTES: u64 = 64 * 1024;

pub const CERT_RENEWAL_BUFFER_MS: i64 = 5 * 60 * 1000;
pub const PERSISTED_CERT_LIFETIME_MS: i64 = 365 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertFingerprint {
    pub cert_der_base64: String,
    pub cert_sha256: String,
    pub spki_sha256: String,
    pub identity_pub: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EphemeralQuicCertificate {
    pub cert_pem: String,
    pub key_pem: String,
    pub cert_der_base64: String,
    pub cert_sha256: String,
    pub spki_sha256: String,
    pub identity_pub: String,
    pub not_before: String,
    pub not_after: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct H3ListenerConfig {
    version: u8,
    port: u16,
}

pub fn resolve_h3_pairing_store_dir(store_root: &Path) -> PathBuf {
    store_root.join(MOBILE_PAIRING_DIRNAME)
}

#[derive(Clone, Copy)]
struct DerTlv<'a> {
    tag: u8,
    raw: &'a [u8],
    value: &'a [u8],
}

struct ParsedX509<'a> {
    spki_der: &'a [u8],
    not_before_ms: i64,
    not_after_ms: i64,
}

fn read_der_tlv(input: &[u8]) -> anyhow::Result<(DerTlv<'_>, &[u8])> {
    let (&tag, after_tag) = input
        .split_first()
        .ok_or_else(|| anyhow::anyhow!("unexpected EOF reading DER tag"))?;
    if tag & 0x1f == 0x1f {
        anyhow::bail!("high-tag-number DER tag is unsupported");
    }
    let (&len_byte, after_len_byte) = after_tag
        .split_first()
        .ok_or_else(|| anyhow::anyhow!("unexpected EOF reading DER length"))?;
    let (len, header_len, body_and_rest) = if len_byte < 0x80 {
        (len_byte as usize, 2usize, after_len_byte)
    } else if len_byte == 0x80 {
        anyhow::bail!("indefinite DER length is not allowed");
    } else if len_byte == 0xff {
        anyhow::bail!("reserved DER length octet 0xff");
    } else {
        let count = (len_byte & 0x7f) as usize;
        if count > std::mem::size_of::<usize>() {
            anyhow::bail!("DER length exceeds platform pointer width");
        }
        if after_len_byte.len() < count {
            anyhow::bail!("unexpected EOF reading DER length octets");
        }
        let (len_octets, body_and_rest) = after_len_byte.split_at(count);
        if len_octets[0] == 0 {
            anyhow::bail!("non-minimal DER length encoding");
        }
        let mut len = 0usize;
        for &b in len_octets {
            len = (len << 8) | (b as usize);
        }
        if len < 0x80 {
            anyhow::bail!("non-minimal DER long-form length");
        }
        (len, 2 + count, body_and_rest)
    };
    if body_and_rest.len() < len {
        anyhow::bail!("truncated DER value");
    }
    let (value, rest) = body_and_rest.split_at(len);
    let raw_len = header_len
        .checked_add(len)
        .ok_or_else(|| anyhow::anyhow!("DER length overflow"))?;
    Ok((
        DerTlv {
            tag,
            raw: &input[..raw_len],
            value,
        },
        rest,
    ))
}

fn read_der_tag<'a>(
    input: &'a [u8],
    expected: u8,
    label: &str,
) -> anyhow::Result<(DerTlv<'a>, &'a [u8])> {
    let (tlv, rest) = read_der_tlv(input)?;
    if tlv.tag != expected {
        anyhow::bail!(
            "expected DER tag 0x{expected:02x} for {label}, got 0x{:02x}",
            tlv.tag
        );
    }
    Ok((tlv, rest))
}

fn parse_ascii_digits(bytes: &[u8]) -> anyhow::Result<u32> {
    if bytes.is_empty() {
        anyhow::bail!("empty ASN.1 time field");
    }
    let mut value = 0u32;
    for &b in bytes {
        if !b.is_ascii_digit() {
            anyhow::bail!("non-digit byte in ASN.1 time");
        }
        value = value * 10 + u32::from(b - b'0');
    }
    Ok(value)
}

fn parse_x509_time_ms(tlv: DerTlv<'_>) -> anyhow::Result<i64> {
    let (year, tail) = match tlv.tag {
        // RFC 5280 §4.1.2.5.1: UTCTime is strictly YYMMDDHHMMSSZ; >= 50 -> 19xx, < 50 -> 20xx.
        0x17 => {
            if tlv.value.len() != 13 || tlv.value[12] != b'Z' {
                anyhow::bail!("invalid UTCTime encoding");
            }
            let yy = parse_ascii_digits(&tlv.value[0..2])?;
            let year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
            (year, &tlv.value[2..12])
        }
        // RFC 5280 §4.1.2.5.2: GeneralizedTime is strictly YYYYMMDDHHMMSSZ (no fractional seconds).
        0x18 => {
            if tlv.value.len() != 15 || tlv.value[14] != b'Z' {
                anyhow::bail!("invalid GeneralizedTime encoding");
            }
            let year = parse_ascii_digits(&tlv.value[0..4])?;
            (year, &tlv.value[4..14])
        }
        tag => anyhow::bail!("expected UTCTime or GeneralizedTime, got 0x{tag:02x}"),
    };
    let month = parse_ascii_digits(&tail[0..2])?;
    let day = parse_ascii_digits(&tail[2..4])?;
    let hour = parse_ascii_digits(&tail[4..6])?;
    let minute = parse_ascii_digits(&tail[6..8])?;
    let second = parse_ascii_digits(&tail[8..10])?;
    let dt = NaiveDate::from_ymd_opt(year as i32, month, day)
        .and_then(|d| d.and_hms_opt(hour, minute, second))
        .ok_or_else(|| anyhow::anyhow!("invalid calendar date/time in ASN.1 time"))?;
    dt.and_utc()
        .timestamp()
        .checked_mul(1000)
        .ok_or_else(|| anyhow::anyhow!("ASN.1 timestamp overflow"))
}

fn validate_bit_string(value: &[u8], label: &str) -> anyhow::Result<()> {
    let (&unused_bits, payload) = value
        .split_first()
        .ok_or_else(|| anyhow::anyhow!("empty DER BIT STRING for {label}"))?;
    if unused_bits >= 8 || (payload.is_empty() && unused_bits != 0) {
        anyhow::bail!("invalid DER BIT STRING unused-bits count for {label}");
    }
    if let Some(&last) = payload.last()
        && last.trailing_zeros() < u32::from(unused_bits)
    {
        anyhow::bail!("non-zero unused trailing bits in DER BIT STRING for {label}");
    }
    Ok(())
}

fn parse_x509_der_info(der: &[u8]) -> anyhow::Result<ParsedX509<'_>> {
    let (cert, trailing) = read_der_tag(der, 0x30, "Certificate")?;
    if !trailing.is_empty() {
        anyhow::bail!("trailing bytes after Certificate");
    }
    let (tbs, rest) = read_der_tag(cert.value, 0x30, "TBSCertificate")?;
    let (_sig_alg, rest) = read_der_tag(rest, 0x30, "signatureAlgorithm")?;
    let (sig_val, rest) = read_der_tag(rest, 0x03, "signatureValue")?;
    validate_bit_string(sig_val.value, "signatureValue")?;
    if !rest.is_empty() {
        anyhow::bail!("trailing bytes inside Certificate");
    }

    let mut cursor = tbs.value;
    if cursor.first() == Some(&0xa0) {
        let (ver_wrap, next) = read_der_tag(cursor, 0xa0, "version")?;
        let (ver_int, ver_rest) = read_der_tag(ver_wrap.value, 0x02, "version INTEGER")?;
        if !ver_rest.is_empty() || !matches!(ver_int.value, [0] | [1] | [2]) {
            anyhow::bail!("invalid X.509 version");
        }
        cursor = next;
    }
    let (serial, cursor) = read_der_tag(cursor, 0x02, "serialNumber")?;
    if serial.value.is_empty() {
        anyhow::bail!("empty X.509 serialNumber");
    }
    let (_tbs_sig, cursor) = read_der_tag(cursor, 0x30, "signature")?;
    let (_issuer, cursor) = read_der_tag(cursor, 0x30, "issuer")?;
    let (validity, cursor) = read_der_tag(cursor, 0x30, "validity")?;
    let (nb_tlv, v_rest) = read_der_tlv(validity.value)?;
    let (na_tlv, v_rest) = read_der_tlv(v_rest)?;
    if !v_rest.is_empty() {
        anyhow::bail!("trailing bytes inside Validity");
    }
    let not_before_ms = parse_x509_time_ms(nb_tlv)?;
    let not_after_ms = parse_x509_time_ms(na_tlv)?;

    let (_subject, cursor) = read_der_tag(cursor, 0x30, "subject")?;
    let (spki, mut tail) = read_der_tag(cursor, 0x30, "subjectPublicKeyInfo")?;
    let (_pk_alg, spki_rest) = read_der_tag(spki.value, 0x30, "subjectPublicKeyInfo.algorithm")?;
    let (pk_bits, spki_rest) = read_der_tag(spki_rest, 0x03, "subjectPublicKey")?;
    validate_bit_string(pk_bits.value, "subjectPublicKey")?;
    if !spki_rest.is_empty() {
        anyhow::bail!("trailing bytes inside subjectPublicKeyInfo");
    }
    while !tail.is_empty() {
        let (_, next) = read_der_tlv(tail)?;
        tail = next;
    }

    Ok(ParsedX509 {
        spki_der: spki.raw,
        not_before_ms,
        not_after_ms,
    })
}

pub fn fingerprint_x509_der(der: &[u8]) -> anyhow::Result<CertFingerprint> {
    let parsed = parse_x509_der_info(der)
        .map_err(|e| anyhow::anyhow!("Invalid X.509 certificate DER: {e}"))?;
    Ok(fingerprint_from_spki(der, parsed.spki_der))
}

fn fingerprint_from_spki(der: &[u8], spki_der: &[u8]) -> CertFingerprint {
    let cert_der_base64 = BASE64.encode(der);
    let cert_sha256 = hex::encode(Sha256::digest(der));
    let spki_sha256 = BASE64URL_NOPAD.encode(&Sha256::digest(spki_der));
    let identity_pub = BASE64URL_NOPAD.encode(spki_der);
    CertFingerprint {
        cert_der_base64,
        cert_sha256,
        spki_sha256,
        identity_pub,
    }
}

fn format_epoch_millis_iso(ms: i64) -> String {
    Utc.timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn create_ephemeral_quic_certificate(
    now_ms: i64,
    lifetime_ms: i64,
) -> anyhow::Result<EphemeralQuicCertificate> {
    let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params
        .distinguished_name
        .push(DnType::CommonName, CERT_COMMON_NAME);

    let mut serial = [0u8; 16];
    rand::fill(&mut serial);
    // Keep top bit clear so ASN.1 INTEGER is positive and compact.
    serial[0] &= 0x7f;
    serial[0] |= 0x01;
    params.serial_number = Some(SerialNumber::from_slice(&serial));

    let not_before_sec = now_ms.div_euclid(1000);
    let end_ms = now_ms.saturating_add(lifetime_ms.max(1000));
    let not_after_sec = end_ms.div_euclid(1000);
    params.not_before = OffsetDateTime::from_unix_timestamp(not_before_sec)?;
    params.not_after = OffsetDateTime::from_unix_timestamp(not_after_sec)?;
    params.is_ca = IsCa::ExplicitNoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.use_authority_key_identifier_extension = false;

    let cert = params.self_signed(&key_pair)?;
    let cert_der = cert.der().as_ref();
    let fp = fingerprint_x509_der(cert_der)?;

    Ok(EphemeralQuicCertificate {
        cert_pem: cert.pem(),
        key_pem: key_pair.serialize_pem(),
        cert_der_base64: fp.cert_der_base64,
        cert_sha256: fp.cert_sha256,
        spki_sha256: fp.spki_sha256,
        identity_pub: fp.identity_pub,
        not_before: format_epoch_millis_iso(not_before_sec * 1000),
        not_after: format_epoch_millis_iso(not_after_sec * 1000),
    })
}

pub fn certificate_from_pem(
    cert_pem: &str,
    key_pem: &str,
) -> anyhow::Result<EphemeralQuicCertificate> {
    let mut certs = CertificateDer::pem_slice_iter(cert_pem.as_bytes());
    let first_cert = certs
        .next()
        .ok_or_else(|| anyhow::anyhow!("Certificate PEM contained no CERTIFICATE block"))?
        .map_err(|e| anyhow::anyhow!("Invalid certificate PEM: {e}"))?;
    let _private_key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|e| anyhow::anyhow!("Invalid private key PEM: {e}"))?;

    let parsed = parse_x509_der_info(first_cert.as_ref())
        .map_err(|e| anyhow::anyhow!("Invalid X.509 certificate: {e}"))?;
    let fp = fingerprint_from_spki(first_cert.as_ref(), parsed.spki_der);
    let not_before_ms = parsed.not_before_ms;
    let not_after_ms = parsed.not_after_ms;

    Ok(EphemeralQuicCertificate {
        cert_pem: cert_pem.to_owned(),
        key_pem: key_pem.to_owned(),
        cert_der_base64: fp.cert_der_base64,
        cert_sha256: fp.cert_sha256,
        spki_sha256: fp.spki_sha256,
        identity_pub: fp.identity_pub,
        not_before: format_epoch_millis_iso(not_before_ms),
        not_after: format_epoch_millis_iso(not_after_ms),
    })
}

pub fn is_certificate_usable(cert: &EphemeralQuicCertificate, now_ms: i64) -> bool {
    let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(&cert.not_after) else {
        return false;
    };
    parsed.timestamp_millis().saturating_sub(now_ms) > CERT_RENEWAL_BUFFER_MS
}

pub fn clear_persisted_h3_listener_identity(store_root: &Path) {
    let dir = resolve_h3_pairing_store_dir(store_root);
    let _ = std::fs::remove_file(dir.join(TLS_CERT_FILE_NAME));
    let _ = std::fs::remove_file(dir.join(TLS_KEY_FILE_NAME));
}

pub fn load_or_create_persisted_quic_certificate(
    store_root: &Path,
    force_rotate: bool,
) -> anyhow::Result<EphemeralQuicCertificate> {
    let dir = resolve_h3_pairing_store_dir(store_root);
    let cert_path = dir.join(TLS_CERT_FILE_NAME);
    let key_path = dir.join(TLS_KEY_FILE_NAME);
    let now_ms = Utc::now().timestamp_millis();

    if force_rotate {
        clear_persisted_h3_listener_identity(store_root);
    } else if let (Ok(cert_pem), Ok(key_pem)) = (
        read_regular_file_bounded(&cert_path, MAX_PEM_FILE_BYTES),
        read_regular_file_bounded(&key_path, MAX_PEM_FILE_BYTES),
    ) && let Ok(existing) = certificate_from_pem(&cert_pem, &key_pem)
        && is_certificate_usable(&existing, now_ms)
    {
        return Ok(existing);
    }

    let cert = create_ephemeral_quic_certificate(now_ms, PERSISTED_CERT_LIFETIME_MS)?;
    ensure_private_dir_sync(&dir)?;
    write_text_file_atomic(&cert_path, &cert.cert_pem, Some(0o600))?;
    write_text_file_atomic(&key_path, &cert.key_pem, Some(0o600))?;
    Ok(cert)
}

pub fn resolve_persisted_h3_port(store_root: &Path, requested_port: Option<u16>) -> u16 {
    if let Some(p) = requested_port
        && p > 0
    {
        return p;
    }
    let path = resolve_h3_pairing_store_dir(store_root).join(LISTENER_CONFIG_FILE_NAME);
    let Ok(raw) = read_regular_file_bounded(&path, MAX_LISTENER_CONFIG_BYTES) else {
        return 0;
    };
    let Ok(cfg) = serde_json::from_str::<H3ListenerConfig>(&raw) else {
        return 0;
    };
    if cfg.version == 1 { cfg.port } else { 0 }
}

pub fn persist_h3_listener_port(store_root: &Path, port: u16) -> anyhow::Result<()> {
    if port == 0 {
        return Ok(());
    }
    let dir = resolve_h3_pairing_store_dir(store_root);
    ensure_private_dir_sync(&dir)?;
    let path = dir.join(LISTENER_CONFIG_FILE_NAME);
    let payload = serde_json::to_string_pretty(&H3ListenerConfig { version: 1, port })?;
    write_text_file_atomic(&path, &payload, Some(0o600))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use rcgen::PublicKeyData;

    use super::*;

    fn tlv(tag: u8, value: &[u8]) -> DerTlv<'_> {
        DerTlv {
            tag,
            raw: value,
            value,
        }
    }

    #[test]
    fn rcgen_cert_round_trip_matches_spki_and_validity() {
        let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let mut params = CertificateParams::new(vec!["example.test".to_owned()]).unwrap();
        let nb_sec = 1_735_689_600i64; // 2025-01-01T00:00:00Z (UTCTime)
        let na_sec = 2_556_143_999i64; // 2050-12-31T23:59:59Z (GeneralizedTime)
        params.not_before = OffsetDateTime::from_unix_timestamp(nb_sec).unwrap();
        params.not_after = OffsetDateTime::from_unix_timestamp(na_sec).unwrap();
        let cert = params.self_signed(&key_pair).unwrap();

        let parsed = parse_x509_der_info(cert.der().as_ref()).unwrap();
        assert_eq!(parsed.spki_der, key_pair.subject_public_key_info());
        assert_eq!(parsed.not_before_ms, nb_sec * 1000);
        assert_eq!(parsed.not_after_ms, na_sec * 1000);

        let fp = fingerprint_x509_der(cert.der().as_ref()).unwrap();
        assert_eq!(
            fp.identity_pub,
            BASE64URL_NOPAD.encode(&key_pair.subject_public_key_info())
        );
    }

    #[test]
    fn parses_utctime_and_generalized_time_bounds() {
        assert_eq!(
            parse_x509_time_ms(tlv(0x17, b"500101000000Z")).unwrap(),
            NaiveDate::from_ymd_opt(1950, 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp()
                * 1000
        );
        assert_eq!(
            parse_x509_time_ms(tlv(0x17, b"991231235959Z")).unwrap(),
            NaiveDate::from_ymd_opt(1999, 12, 31)
                .unwrap()
                .and_hms_opt(23, 59, 59)
                .unwrap()
                .and_utc()
                .timestamp()
                * 1000
        );
        assert_eq!(
            parse_x509_time_ms(tlv(0x17, b"000101000000Z")).unwrap(),
            NaiveDate::from_ymd_opt(2000, 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp()
                * 1000
        );
        assert_eq!(
            parse_x509_time_ms(tlv(0x17, b"491231235959Z")).unwrap(),
            NaiveDate::from_ymd_opt(2049, 12, 31)
                .unwrap()
                .and_hms_opt(23, 59, 59)
                .unwrap()
                .and_utc()
                .timestamp()
                * 1000
        );
        assert_eq!(
            parse_x509_time_ms(tlv(0x18, b"20500101000000Z")).unwrap(),
            NaiveDate::from_ymd_opt(2050, 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp()
                * 1000
        );
        assert_eq!(
            parse_x509_time_ms(tlv(0x18, b"99991231235959Z")).unwrap(),
            NaiveDate::from_ymd_opt(9999, 12, 31)
                .unwrap()
                .and_hms_opt(23, 59, 59)
                .unwrap()
                .and_utc()
                .timestamp()
                * 1000
        );

        for (tag, bad) in [
            (0x17, &b"250101000000+0000"[..]),
            (0x17, &b"250101000000"[..]),
            (0x17, &b"230229000000Z"[..]),
            (0x17, &b"251301000000Z"[..]),
            (0x17, &b"250101000060Z"[..]),
            (0x18, &b"20500101000000.5Z"[..]),
            (0x18, &b"20500101000000+0000"[..]),
            (0x18, &b"2050010100000Z"[..]),
            (0x16, &b"250101000000Z"[..]),
        ] {
            assert!(
                parse_x509_time_ms(tlv(tag, bad)).is_err(),
                "expected error for tag 0x{tag:02x} value {:?}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn rejects_malformed_der_and_trailing_bytes() {
        assert!(read_der_tlv(&[]).is_err());
        assert!(read_der_tlv(&[0x30]).is_err());
        assert!(read_der_tlv(&[0x1f, 0x01, 0x00]).is_err()); // high-tag-number
        assert!(read_der_tlv(&[0x30, 0x80, 0x00, 0x00]).is_err()); // indefinite length
        assert!(read_der_tlv(&[0x30, 0xff, 0x00]).is_err()); // reserved 0xff
        assert!(read_der_tlv(&[0x30, 0x81, 0x01, 0x00]).is_err()); // non-minimal long form
        assert!(read_der_tlv(&[0x30, 0x82, 0x00, 0x80]).is_err()); // leading zero length
        assert!(read_der_tlv(&[0x30, 0x05, 0x01, 0x02]).is_err()); // truncated

        let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let params = CertificateParams::new(Vec::<String>::new()).unwrap();
        let cert = params.self_signed(&key_pair).unwrap();
        let der = cert.der().as_ref();
        assert!(fingerprint_x509_der(&der[..der.len() - 1]).is_err());
        let mut with_trailing = der.to_vec();
        with_trailing.push(0x00);
        assert!(fingerprint_x509_der(&with_trailing).is_err());
        let mut bad_tag = der.to_vec();
        bad_tag[0] = 0x31;
        assert!(fingerprint_x509_der(&bad_tag).is_err());
    }

    #[test]
    fn validates_bit_string_unused_bits() {
        assert!(validate_bit_string(&[], "test").is_err());
        assert!(validate_bit_string(&[0x01], "test").is_err());
        assert!(validate_bit_string(&[0x08, 0x00], "test").is_err());
        assert!(validate_bit_string(&[0x01, 0xff], "test").is_err());
        assert!(validate_bit_string(&[0x02, 0x02], "test").is_err());
        assert!(validate_bit_string(&[0x00], "test").is_ok());
        assert!(validate_bit_string(&[0x00, 0xff], "test").is_ok());
        assert!(validate_bit_string(&[0x01, 0xfe], "test").is_ok());
        assert!(validate_bit_string(&[0x07, 0x80], "test").is_ok());
    }
}
