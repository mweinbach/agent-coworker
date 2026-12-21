use std::net::IpAddr;
use std::path::{Path, PathBuf};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use chrono::{DateTime, Datelike, NaiveDate, SecondsFormat, TimeZone, Timelike, Utc};
use cowork_config::{ensure_private_dir_sync, write_text_file_atomic};
use data_encoding::{BASE64, BASE64URL_NOPAD, HEXLOWER};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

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
    let cert_sha256 = HEXLOWER.encode(&Sha256::digest(der));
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

const OID_COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03]; // 2.5.4.3
const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]; // 1.2.840.10045.2.1
const OID_PRIME256V1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07]; // 1.2.840.10045.3.1.7
const OID_ECDSA_WITH_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]; // 1.2.840.10045.4.3.2
const OID_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f]; // 2.5.29.15
const OID_SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11]; // 2.5.29.17
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13]; // 2.5.29.19
const OID_EXTENSION_REQUEST: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x0e]; // 1.2.840.113549.1.9.14

fn der_tlv(tag: u8, value: &[u8]) -> Vec<u8> {
    let len = value.len();
    let mut out = Vec::with_capacity(2 + std::mem::size_of::<usize>() + len);
    out.push(tag);
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let be = len.to_be_bytes();
        let first = be.iter().position(|&b| b != 0).unwrap_or(be.len() - 1);
        let count = be.len() - first;
        out.push(0x80 | (count as u8));
        out.extend_from_slice(&be[first..]);
    }
    out.extend_from_slice(value);
    out
}

fn der_sequence(parts: &[&[u8]]) -> Vec<u8> {
    let total: usize = parts.iter().map(|p| p.len()).sum();
    let mut body = Vec::with_capacity(total);
    for part in parts {
        body.extend_from_slice(part);
    }
    der_tlv(0x30, &body)
}

fn der_oid(body: &[u8]) -> Vec<u8> {
    der_tlv(0x06, body)
}

fn der_bit_string(unused_bits: u8, data: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(1 + data.len());
    body.push(unused_bits);
    body.extend_from_slice(data);
    der_tlv(0x03, &body)
}

fn der_positive_integer(bytes: &[u8]) -> Vec<u8> {
    let first_nonzero = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    let trimmed = &bytes[first_nonzero..];
    if trimmed.is_empty() {
        der_tlv(0x02, &[0x00])
    } else if trimmed[0] & 0x80 != 0 {
        let mut body = Vec::with_capacity(trimmed.len() + 1);
        body.push(0x00);
        body.extend_from_slice(trimmed);
        der_tlv(0x02, &body)
    } else {
        der_tlv(0x02, trimmed)
    }
}

fn der_x509_time(unix_sec: i64) -> anyhow::Result<Vec<u8>> {
    let dt = DateTime::from_timestamp(unix_sec, 0)
        .ok_or_else(|| anyhow::anyhow!("X.509 timestamp out of range: {unix_sec}"))?;
    let year = dt.year();
    if (1950..=2049).contains(&year) {
        let formatted = format!(
            "{:02}{:02}{:02}{:02}{:02}{:02}Z",
            year % 100,
            dt.month(),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second()
        );
        Ok(der_tlv(0x17, formatted.as_bytes()))
    } else if (2050..=9999).contains(&year) {
        let formatted = format!(
            "{:04}{:02}{:02}{:02}{:02}{:02}Z",
            year,
            dt.month(),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second()
        );
        Ok(der_tlv(0x18, formatted.as_bytes()))
    } else {
        anyhow::bail!("X.509 certificate year {year} out of supported range 1950..=9999");
    }
}

fn der_ecdsa_sha256_alg_id() -> Vec<u8> {
    // RFC 5758 §3.2: omit AlgorithmIdentifier parameters for ecdsa-with-SHA256.
    der_sequence(&[&der_oid(OID_ECDSA_WITH_SHA256)])
}

fn der_p256_spki(uncompressed_public_key: &[u8]) -> Vec<u8> {
    let alg = der_sequence(&[&der_oid(OID_EC_PUBLIC_KEY), &der_oid(OID_PRIME256V1)]);
    let bits = der_bit_string(0, uncompressed_public_key);
    der_sequence(&[&alg, &bits])
}

fn der_cn_name(common_name: &str) -> Vec<u8> {
    if common_name.is_empty() {
        return der_tlv(0x30, &[]);
    }
    let atv = der_sequence(&[
        &der_oid(OID_COMMON_NAME),
        &der_tlv(0x0c, common_name.as_bytes()),
    ]);
    let rdn = der_tlv(0x31, &atv);
    der_tlv(0x30, &rdn)
}

fn der_extension(oid: &[u8], critical: bool, value: &[u8]) -> Vec<u8> {
    let oid_tlv = der_oid(oid);
    let val_tlv = der_tlv(0x04, value);
    if critical {
        let crit_tlv = der_tlv(0x01, &[0xff]);
        der_sequence(&[&oid_tlv, &crit_tlv, &val_tlv])
    } else {
        der_sequence(&[&oid_tlv, &val_tlv])
    }
}

fn der_san_extension(sans: &[String], critical: bool) -> anyhow::Result<Vec<u8>> {
    let mut body = Vec::new();
    for san in sans {
        match san.parse::<IpAddr>() {
            Ok(IpAddr::V4(v4)) => body.extend_from_slice(&der_tlv(0x87, &v4.octets())),
            Ok(IpAddr::V6(v6)) => body.extend_from_slice(&der_tlv(0x87, &v6.octets())),
            Err(_) => {
                if san.is_empty() || !san.is_ascii() || san.bytes().any(|b| b <= 0x20 || b == 0x7f)
                {
                    anyhow::bail!(
                        "Invalid DNS subjectAltName {san:?}: must be non-empty printable ASCII"
                    );
                }
                body.extend_from_slice(&der_tlv(0x82, san.as_bytes()));
            }
        }
    }
    let general_names = der_tlv(0x30, &body);
    Ok(der_extension(
        OID_SUBJECT_ALT_NAME,
        critical,
        &general_names,
    ))
}

fn encode_pem(label: &str, der: &[u8]) -> String {
    let b64 = BASE64.encode(der);
    let mut out = String::with_capacity(label.len() * 2 + b64.len() + b64.len() / 64 + 34);
    out.push_str("-----BEGIN ");
    out.push_str(label);
    out.push_str("-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(chunk).expect("base64 output is ASCII"));
        out.push('\n');
    }
    out.push_str("-----END ");
    out.push_str(label);
    out.push_str("-----\n");
    out
}

fn generate_p256_key_pair() -> anyhow::Result<(EcdsaKeyPair, String)> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
        .map_err(|_| anyhow::anyhow!("Failed to generate P-256 ECDSA key pair"))?;
    let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref())
        .map_err(|err| anyhow::anyhow!("Failed to parse generated P-256 ECDSA key pair: {err}"))?;
    let key_pem = encode_pem("PRIVATE KEY", pkcs8.as_ref());
    Ok((key_pair, key_pem))
}

fn sign_der_envelope(key_pair: &EcdsaKeyPair, body_der: &[u8]) -> anyhow::Result<Vec<u8>> {
    let rng = SystemRandom::new();
    let sig = key_pair
        .sign(&rng, body_der)
        .map_err(|_| anyhow::anyhow!("Failed to sign DER structure with P-256 ECDSA"))?;
    let alg_id = der_ecdsa_sha256_alg_id();
    let sig_bits = der_bit_string(0, sig.as_ref());
    Ok(der_sequence(&[body_der, &alg_id, &sig_bits]))
}

fn build_self_signed_p256_leaf_der(
    key_pair: &EcdsaKeyPair,
    common_name: &str,
    serial: &[u8],
    not_before_sec: i64,
    not_after_sec: i64,
) -> anyhow::Result<Vec<u8>> {
    let version = der_tlv(0xa0, &der_tlv(0x02, &[0x02])); // v3
    let serial_tlv = der_positive_integer(serial);
    let sig_alg = der_ecdsa_sha256_alg_id();
    let name = der_cn_name(common_name);
    let nb = der_x509_time(not_before_sec)?;
    let na = der_x509_time(not_after_sec)?;
    let validity = der_sequence(&[&nb, &na]);
    let spki = der_p256_spki(key_pair.public_key().as_ref());
    // KeyUsage: digitalSignature (bit 0 -> 0x80 with 7 unused trailing bits), critical.
    let key_usage_ext = der_extension(OID_KEY_USAGE, true, &der_bit_string(7, &[0x80]));
    // BasicConstraints: CA:FALSE (omit DEFAULT FALSE cA field in DER), critical.
    let basic_constraints_ext = der_extension(OID_BASIC_CONSTRAINTS, true, &der_tlv(0x30, &[]));
    let exts_seq = der_sequence(&[&key_usage_ext, &basic_constraints_ext]);
    let exts_wrap = der_tlv(0xa3, &exts_seq);
    let tbs = der_sequence(&[
        &version,
        &serial_tlv,
        &sig_alg,
        &name,
        &validity,
        &name,
        &spki,
        &exts_wrap,
    ]);
    sign_der_envelope(key_pair, &tbs)
}

pub(crate) fn generate_p256_csr_pem(
    common_name: &str,
    sans: &[String],
) -> anyhow::Result<(String, String)> {
    let (key_pair, key_pem) = generate_p256_key_pair()?;
    let version = der_tlv(0x02, &[0x00]); // PKCS#10 v1
    let subject = der_cn_name(common_name);
    let spki = der_p256_spki(key_pair.public_key().as_ref());
    let attrs = if sans.is_empty() {
        // RFC 2986 §4.1: attributes [0] IMPLICIT is mandatory even when empty.
        der_tlv(0xa0, &[])
    } else {
        let san_ext = der_san_extension(sans, common_name.is_empty())?;
        let exts_seq = der_tlv(0x30, &san_ext);
        let attr_vals = der_tlv(0x31, &exts_seq);
        let attr = der_sequence(&[&der_oid(OID_EXTENSION_REQUEST), &attr_vals]);
        der_tlv(0xa0, &attr)
    };
    let cri = der_sequence(&[&version, &subject, &spki, &attrs]);
    let csr_der = sign_der_envelope(&key_pair, &cri)?;
    Ok((encode_pem("CERTIFICATE REQUEST", &csr_der), key_pem))
}

pub fn create_ephemeral_quic_certificate(
    now_ms: i64,
    lifetime_ms: i64,
) -> anyhow::Result<EphemeralQuicCertificate> {
    let (key_pair, key_pem) = generate_p256_key_pair()?;

    let mut serial = [0u8; 16];
    getrandom::fill(&mut serial).map_err(|err| anyhow::anyhow!("OS CSPRNG unavailable: {err}"))?;
    // Keep top bit clear and non-zero so the 16-byte ASN.1 INTEGER is strictly positive and minimal.
    serial[0] &= 0x7f;
    serial[0] |= 0x01;

    let not_before_sec = now_ms.div_euclid(1000);
    let end_ms = now_ms.saturating_add(lifetime_ms.max(1000));
    let not_after_sec = end_ms.div_euclid(1000);

    let cert_der = build_self_signed_p256_leaf_der(
        &key_pair,
        CERT_COMMON_NAME,
        &serial,
        not_before_sec,
        not_after_sec,
    )?;
    let fp = fingerprint_x509_der(&cert_der)?;

    Ok(EphemeralQuicCertificate {
        cert_pem: encode_pem("CERTIFICATE", &cert_der),
        key_pem,
        cert_der_base64: fp.cert_der_base64,
        cert_sha256: fp.cert_sha256,
        spki_sha256: fp.spki_sha256,
        identity_pub: fp.identity_pub,
        not_before: format_epoch_millis_iso(not_before_sec.saturating_mul(1000)),
        not_after: format_epoch_millis_iso(not_after_sec.saturating_mul(1000)),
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
    use aws_lc_rs::encoding::{AsDer, PublicKeyX509Der};
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
    use rustls::pki_types::CertificateSigningRequestDer;

    use super::*;

    fn tlv(tag: u8, value: &[u8]) -> DerTlv<'_> {
        DerTlv {
            tag,
            raw: value,
            value,
        }
    }

    #[test]
    fn self_signed_cert_round_trip_matches_spki_validity_and_signature() {
        let (key_pair, _key_pem) = generate_p256_key_pair().unwrap();
        let nb_sec = 1_735_689_600i64; // 2025-01-01T00:00:00Z (UTCTime)
        let na_sec = 2_556_143_999i64; // 2050-12-31T23:59:59Z (GeneralizedTime)
        let serial = [0x01, 0x02, 0x03, 0x04];
        let cert_der =
            build_self_signed_p256_leaf_der(&key_pair, CERT_COMMON_NAME, &serial, nb_sec, na_sec)
                .unwrap();

        let expected_spki: PublicKeyX509Der<'static> = key_pair.public_key().as_der().unwrap();
        let parsed = parse_x509_der_info(&cert_der).unwrap();
        assert_eq!(parsed.spki_der, expected_spki.as_ref());
        assert_eq!(parsed.not_before_ms, nb_sec * 1000);
        assert_eq!(parsed.not_after_ms, na_sec * 1000);

        // Verify the self-signature over TBSCertificate.
        let (cert_seq, _) = read_der_tag(&cert_der, 0x30, "Certificate").unwrap();
        let (tbs, rest) = read_der_tag(cert_seq.value, 0x30, "TBSCertificate").unwrap();
        let (_alg, rest) = read_der_tag(rest, 0x30, "signatureAlgorithm").unwrap();
        let (sig, _) = read_der_tag(rest, 0x03, "signatureValue").unwrap();
        assert_eq!(sig.value[0], 0);
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, key_pair.public_key().as_ref())
            .verify(tbs.raw, &sig.value[1..])
            .expect("self-signed certificate signature must verify");

        let fp = fingerprint_x509_der(&cert_der).unwrap();
        assert_eq!(
            fp.identity_pub,
            BASE64URL_NOPAD.encode(expected_spki.as_ref())
        );
    }

    #[test]
    fn encodes_positive_integers_minimally_and_signs_csr() {
        assert_eq!(der_positive_integer(&[]), &[0x02, 0x01, 0x00]);
        assert_eq!(der_positive_integer(&[0x00, 0x00]), &[0x02, 0x01, 0x00]);
        assert_eq!(der_positive_integer(&[0x00, 0x7f]), &[0x02, 0x01, 0x7f]);
        assert_eq!(der_positive_integer(&[0x80]), &[0x02, 0x02, 0x00, 0x80]);
        assert_eq!(
            der_positive_integer(&[0x00, 0x00, 0xff]),
            &[0x02, 0x02, 0x00, 0xff]
        );

        let sans = vec![
            "example.test".to_owned(),
            "*.example.test".to_owned(),
            "127.0.0.1".to_owned(),
        ];
        let (csr_pem, key_pem) = generate_p256_csr_pem("example.test", &sans).unwrap();
        let csr_der = CertificateSigningRequestDer::from_pem_slice(csr_pem.as_bytes()).unwrap();
        let key_der = PrivateKeyDer::from_pem_slice(key_pem.as_bytes()).unwrap();
        let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, key_der.secret_der())
            .unwrap();

        let (csr_seq, trailing) = read_der_tag(csr_der.as_ref(), 0x30, "CSR").unwrap();
        assert!(trailing.is_empty());
        let (cri, rest) = read_der_tag(csr_seq.value, 0x30, "CRI").unwrap();
        let (_alg, rest) = read_der_tag(rest, 0x30, "sigAlg").unwrap();
        let (sig, rest) = read_der_tag(rest, 0x03, "sig").unwrap();
        assert!(rest.is_empty());
        assert_eq!(sig.value[0], 0);
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, kp.public_key().as_ref())
            .verify(cri.raw, &sig.value[1..])
            .expect("CSR signature must verify");
        assert!(csr_der.as_ref().windows(4).any(|w| w == [127, 0, 0, 1]));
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

        let (key_pair, _) = generate_p256_key_pair().unwrap();
        let der = build_self_signed_p256_leaf_der(
            &key_pair,
            CERT_COMMON_NAME,
            &[0x01],
            1_735_689_600,
            1_767_225_600,
        )
        .unwrap();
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

    #[test]
    fn rejects_invalid_dns_sans() {
        for bad in [
            "",
            "bad host",
            "bad\thost",
            "bad\nhost",
            "bad\x00host",
            "bad\x7fhost",
            "bücher.example",
        ] {
            assert!(
                generate_p256_csr_pem("example.com", &[bad.to_owned()]).is_err(),
                "expected invalid DNS SAN {bad:?} to be rejected"
            );
        }
        assert!(
            generate_p256_csr_pem(
                "example.com",
                &["*.example.com".to_owned(), "127.0.0.1".to_owned()]
            )
            .is_ok()
        );
    }
}
