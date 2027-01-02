// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::crypto::hex;

pub const ALGORITHM: &str = "AWS4-HMAC-SHA256";

#[derive(Clone)]
pub struct Signer<'a> {
    pub access_key: &'a str,
    pub secret_key: &'a str,
    pub region: &'a str,
    pub service: &'a str,
}

#[derive(Debug, Clone)]
pub struct Request<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a [(String, String)],
    pub headers: &'a [(String, String)],
    pub payload_hash: &'a str,
    pub amz_date: &'a str,
}

pub fn uri_encode(s: &str, keep_slash: bool) -> String {
    quire_base::enc::percent_encode(s, if keep_slash { b"/" } else { b"" })
}

pub fn encode_path(path: &str) -> String {
    uri_encode(path, true)
}

pub fn canonical_query(query: &[(String, String)]) -> String {
    let mut pairs: Vec<(String, String)> = query.iter().map(|(k, v)| (uri_encode(k, false), uri_encode(v, false))).collect();
    pairs.sort();
    pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")
}

pub use quire_base::enc::sha256_hex;

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap_or_else(|_| unreachable!("HMAC takes any key length"));
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn canonical_block_and_signed_names(headers: &[(String, String)]) -> (String, String) {
    let mut hs: Vec<(String, String)> =
        headers.iter().map(|(k, v)| (k.trim().to_ascii_lowercase(), v.split_whitespace().collect::<Vec<_>>().join(" "))).collect();
    hs.sort();
    let mut merged: Vec<(String, String)> = Vec::new();
    for (k, v) in hs {
        match merged.last_mut() {
            Some((lk, lv)) if *lk == k => {
                lv.push(',');
                lv.push_str(&v);
            }
            _ => merged.push((k, v)),
        }
    }
    let block = merged.iter().fold(String::new(), |mut s, (k, v)| {
        use std::fmt::Write as _;
        writeln!(s, "{k}:{v}").expect("a String takes any text");
        s
    });
    let names = merged.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
    (block, names)
}

impl Signer<'_> {
    pub fn canonical_request(req: &Request<'_>) -> String {
        let (headers, signed) = canonical_block_and_signed_names(req.headers);
        format!("{}\n{}\n{}\n{headers}\n{signed}\n{}", req.method, req.path, canonical_query(req.query), req.payload_hash)
    }

    fn scope(&self, date: &str) -> String {
        format!("{date}/{}/{}/aws4_request", self.region, self.service)
    }

    pub fn signature(&self, req: &Request<'_>) -> String {
        let date = req.amz_date.get(..8).unwrap_or_default();
        let to_sign =
            format!("{ALGORITHM}\n{}\n{}\n{}", req.amz_date, self.scope(date), sha256_hex(Self::canonical_request(req).as_bytes()));
        let k_date = hmac(format!("AWS4{}", self.secret_key).as_bytes(), date.as_bytes());
        let k_region = hmac(&k_date, self.region.as_bytes());
        let k_service = hmac(&k_region, self.service.as_bytes());
        let k_signing = hmac(&k_service, b"aws4_request");
        hex(&hmac(&k_signing, to_sign.as_bytes()))
    }

    pub fn authorization(&self, req: &Request<'_>) -> String {
        let (_, signed) = canonical_block_and_signed_names(req.headers);
        let date = req.amz_date.get(..8).unwrap_or_default();
        format!(
            "{ALGORITHM} Credential={}/{}, SignedHeaders={signed}, Signature={}",
            self.access_key,
            self.scope(date),
            self.signature(req)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect()
    }

    const SHA256_OF_NOTHING: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn aws_test_suite_signer() -> Signer<'static> {
        Signer {
            access_key: "AKIDEXAMPLE",
            secret_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
            region: "us-east-1",
            service: "service",
        }
    }

    #[test]
    fn aws_test_suite_get_vanilla() {
        let headers = h(&[("Host", "example.amazonaws.com"), ("X-Amz-Date", "20150830T123600Z")]);
        let req = Request {
            method: "GET",
            path: "/",
            query: &[],
            headers: &headers,
            payload_hash: SHA256_OF_NOTHING,
            amz_date: "20150830T123600Z",
        };
        assert_eq!(
            Signer::canonical_request(&req),
            format!("GET\n/\n\nhost:example.amazonaws.com\nx-amz-date:20150830T123600Z\n\nhost;x-amz-date\n{SHA256_OF_NOTHING}")
        );
        assert_eq!(aws_test_suite_signer().signature(&req), "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31");
        assert_eq!(
            aws_test_suite_signer().authorization(&req),
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, SignedHeaders=host;x-amz-date, \
             Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        );
    }

    #[test]
    fn aws_test_suite_post_vanilla_and_get_vanilla_query_order_key_case() {
        let headers = h(&[("Host", "example.amazonaws.com"), ("X-Amz-Date", "20150830T123600Z")]);
        let post = Request {
            method: "POST",
            path: "/",
            query: &[],
            headers: &headers,
            payload_hash: SHA256_OF_NOTHING,
            amz_date: "20150830T123600Z",
        };
        assert_eq!(aws_test_suite_signer().signature(&post), "5da7c1a2acd57cee7505fc6676e4e544621c30862966e37dddb68e92efbe5d6b");
        let q = vec![("Param2".to_string(), "value2".to_string()), ("Param1".to_string(), "value1".to_string())];
        let get = Request {
            method: "GET",
            path: "/",
            query: &q,
            headers: &headers,
            payload_hash: SHA256_OF_NOTHING,
            amz_date: "20150830T123600Z",
        };
        assert_eq!(aws_test_suite_signer().signature(&get), "b97d918cfa904a5beff61c982a1b6f458b799221646efd99d3219ec94cdf2500");
    }

    fn s3_api_reference_signer() -> Signer<'static> {
        Signer {
            access_key: "AKIAIOSFODNN7EXAMPLE",
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            region: "us-east-1",
            service: "s3",
        }
    }

    #[test]
    fn s3_reference_get_object() {
        let headers = h(&[
            ("Host", "examplebucket.s3.amazonaws.com"),
            ("Range", "bytes=0-9"),
            ("x-amz-content-sha256", SHA256_OF_NOTHING),
            ("x-amz-date", "20130524T000000Z"),
        ]);
        let req = Request {
            method: "GET",
            path: "/test.txt",
            query: &[],
            headers: &headers,
            payload_hash: SHA256_OF_NOTHING,
            amz_date: "20130524T000000Z",
        };
        assert_eq!(s3_api_reference_signer().signature(&req), "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41");
    }

    #[test]
    fn s3_reference_put_object() {
        let body_hash = sha256_hex(b"Welcome to Amazon S3.");
        assert_eq!(body_hash, "44ce7dd67c959e0d3524ffac1771dfbba87d2b6b4b4e99e42034a8b803f8b072");
        let headers = h(&[
            ("Host", "examplebucket.s3.amazonaws.com"),
            ("Date", "Fri, 24 May 2013 00:00:00 GMT"),
            ("x-amz-date", "20130524T000000Z"),
            ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
            ("x-amz-content-sha256", &body_hash),
        ]);
        let req = Request {
            method: "PUT",
            path: &encode_path("/test$file.text"),
            query: &[],
            headers: &headers,
            payload_hash: &body_hash,
            amz_date: "20130524T000000Z",
        };
        assert_eq!(req.path, "/test%24file.text");
        assert_eq!(s3_api_reference_signer().signature(&req), "98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd");
    }

    #[test]
    fn s3_reference_get_lifecycle_and_list() {
        let headers = h(&[
            ("Host", "examplebucket.s3.amazonaws.com"),
            ("x-amz-date", "20130524T000000Z"),
            ("x-amz-content-sha256", SHA256_OF_NOTHING),
        ]);
        let q = vec![("lifecycle".to_string(), String::new())];
        let req = Request {
            method: "GET",
            path: "/",
            query: &q,
            headers: &headers,
            payload_hash: SHA256_OF_NOTHING,
            amz_date: "20130524T000000Z",
        };
        assert_eq!(s3_api_reference_signer().signature(&req), "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543");
        let q = vec![("max-keys".to_string(), "2".to_string()), ("prefix".to_string(), "J".to_string())];
        let req = Request {
            method: "GET",
            path: "/",
            query: &q,
            headers: &headers,
            payload_hash: SHA256_OF_NOTHING,
            amz_date: "20130524T000000Z",
        };
        assert_eq!(s3_api_reference_signer().signature(&req), "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7");
    }

    #[test]
    fn botocore_agrees_on_a_conditional_put_with_a_session_token() {
        let body_hash = sha256_hex(b"hello");
        let headers = h(&[
            ("host", "127.0.0.1:9000"),
            ("if-none-match", "*"),
            ("x-amz-content-sha256", &body_hash),
            ("x-amz-date", "20130524T000000Z"),
            ("x-amz-security-token", "SESSIONTOKEN=="),
        ]);
        let path = encode_path("/my-bucket/notes/quire-sync/a b/ü+x.rev");
        assert_eq!(path, "/my-bucket/notes/quire-sync/a%20b/%C3%BC%2Bx.rev");
        let req =
            Request { method: "PUT", path: &path, query: &[], headers: &headers, payload_hash: &body_hash, amz_date: "20130524T000000Z" };
        let signer = Signer { access_key: "minioadmin", secret_key: "minio/secret+key", region: "eu-central-1", service: "s3" };
        assert_eq!(
            signer.authorization(&req),
            "AWS4-HMAC-SHA256 Credential=minioadmin/20130524/eu-central-1/s3/aws4_request, \
             SignedHeaders=host;if-none-match;x-amz-content-sha256;x-amz-date;x-amz-security-token, \
             Signature=01e98892ffb060a4231fed198db52363f84fa4528d721123e08d2da9767ef760"
        );
    }

    #[test]
    fn encoding_follows_the_s3_rules() {
        assert_eq!(uri_encode("a b+c/d~e_f.g-h", false), "a%20b%2Bc%2Fd~e_f.g-h");
        assert_eq!(encode_path("/bucket/quire-sync/ü"), "/bucket/quire-sync/%C3%BC");
        let q = vec![("prefix".to_string(), "a/b".to_string()), ("delimiter".to_string(), "/".to_string())];
        assert_eq!(canonical_query(&q), "delimiter=%2F&prefix=a%2Fb");
        let (block, names) = canonical_block_and_signed_names(&h(&[("My-Header1", "  a   b   c "), ("Host", "x")]));
        assert_eq!((block.as_str(), names.as_str()), ("host:x\nmy-header1:a b c\n", "host;my-header1"), "trimmed, inner spaces collapsed");
    }
}
