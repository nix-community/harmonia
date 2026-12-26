use std::str::FromStr;

use derive_more::Display;

#[cfg(any(test, feature = "test"))]
use proptest_derive::Arbitrary;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use harmonia_utils_hash::fmt::{NonSRI, ParseHashError, ParseHashErrorKind};
use harmonia_utils_hash::{
    Algorithm, BorrowedHash, Hash, HashFormat as _, HashView as _, Sha256, UnknownAlgorithm,
};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Display, Serialize, Deserialize,
)]
#[cfg_attr(any(test, feature = "test"), derive(Arbitrary))]
#[serde(rename_all = "lowercase")]
pub enum ContentAddressMethod {
    #[display("text")]
    Text,
    #[display("fixed")]
    Flat,
    #[display("fixed:r")]
    #[serde(rename = "nar")]
    NixArchive,
    #[display("fixed:git")]
    Git,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(any(test, feature = "test"), derive(Arbitrary))]
pub enum ContentAddressMethodAlgorithm {
    Text,
    Flat(Algorithm),
    NixArchive(Algorithm),
    Git(Algorithm),
}

impl std::fmt::Display for ContentAddressMethodAlgorithm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Raw representation for JSON serialization/deserialization
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawContentAddressMethodAlgorithm {
    method: ContentAddressMethod,
    hash_algo: Algorithm,
}

impl Serialize for ContentAddressMethodAlgorithm {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let raw = RawContentAddressMethodAlgorithm {
            method: self.method(),
            hash_algo: self.algorithm(),
        };
        raw.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ContentAddressMethodAlgorithm {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawContentAddressMethodAlgorithm::deserialize(deserializer)?;
        Ok(match raw.method {
            ContentAddressMethod::Text => ContentAddressMethodAlgorithm::Text,
            ContentAddressMethod::Flat => ContentAddressMethodAlgorithm::Flat(raw.hash_algo),
            ContentAddressMethod::NixArchive => {
                ContentAddressMethodAlgorithm::NixArchive(raw.hash_algo)
            }
            ContentAddressMethod::Git => ContentAddressMethodAlgorithm::Git(raw.hash_algo),
        })
    }
}

impl ContentAddressMethodAlgorithm {
    pub fn algorithm(&self) -> Algorithm {
        match self {
            ContentAddressMethodAlgorithm::Text => Algorithm::SHA256,
            ContentAddressMethodAlgorithm::Flat(algorithm) => *algorithm,
            ContentAddressMethodAlgorithm::NixArchive(algorithm) => *algorithm,
            ContentAddressMethodAlgorithm::Git(algorithm) => *algorithm,
        }
    }

    pub fn method(&self) -> ContentAddressMethod {
        match self {
            ContentAddressMethodAlgorithm::Text => ContentAddressMethod::Text,
            ContentAddressMethodAlgorithm::Flat(_) => ContentAddressMethod::Flat,
            ContentAddressMethodAlgorithm::NixArchive(_) => ContentAddressMethod::NixArchive,
            ContentAddressMethodAlgorithm::Git(_) => ContentAddressMethod::Git,
        }
    }

    /// Returns the ATerm form (e.g. `"sha256"`, `"r:sha256"`, `"text:sha256"`).
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Text => "text:sha256",
            Self::Flat(Algorithm::MD5) => "md5",
            Self::Flat(Algorithm::SHA1) => "sha1",
            Self::Flat(Algorithm::SHA256) => "sha256",
            Self::Flat(Algorithm::SHA512) => "sha512",
            Self::Flat(Algorithm::BLAKE3) => "blake3",
            Self::NixArchive(Algorithm::MD5) => "r:md5",
            Self::NixArchive(Algorithm::SHA1) => "r:sha1",
            Self::NixArchive(Algorithm::SHA256) => "r:sha256",
            Self::NixArchive(Algorithm::SHA512) => "r:sha512",
            Self::NixArchive(Algorithm::BLAKE3) => "r:blake3",
            Self::Git(Algorithm::MD5) => "git:md5",
            Self::Git(Algorithm::SHA1) => "git:sha1",
            Self::Git(Algorithm::SHA256) => "git:sha256",
            Self::Git(Algorithm::SHA512) => "git:sha512",
            Self::Git(Algorithm::BLAKE3) => "git:blake3",
        }
    }

    /// Returns the worker protocol form (e.g. `"fixed:r:sha256"`, `"text:sha256"`).
    pub const fn as_with_algo_str(&self) -> &'static str {
        match self {
            Self::Text => "text:sha256",
            Self::Flat(Algorithm::MD5) => "fixed:md5",
            Self::Flat(Algorithm::SHA1) => "fixed:sha1",
            Self::Flat(Algorithm::SHA256) => "fixed:sha256",
            Self::Flat(Algorithm::SHA512) => "fixed:sha512",
            Self::Flat(Algorithm::BLAKE3) => "fixed:blake3",
            Self::NixArchive(Algorithm::MD5) => "fixed:r:md5",
            Self::NixArchive(Algorithm::SHA1) => "fixed:r:sha1",
            Self::NixArchive(Algorithm::SHA256) => "fixed:r:sha256",
            Self::NixArchive(Algorithm::SHA512) => "fixed:r:sha512",
            Self::NixArchive(Algorithm::BLAKE3) => "fixed:r:blake3",
            Self::Git(Algorithm::MD5) => "fixed:git:md5",
            Self::Git(Algorithm::SHA1) => "fixed:git:sha1",
            Self::Git(Algorithm::SHA256) => "fixed:git:sha256",
            Self::Git(Algorithm::SHA512) => "fixed:git:sha512",
            Self::Git(Algorithm::BLAKE3) => "fixed:git:blake3",
        }
    }

    /// Renders the worker protocol form.
    pub fn render_with_algo(&self) -> String {
        self.as_with_algo_str().to_owned()
    }

    /// Parses the worker protocol form produced by [`Self::render_with_algo`].
    pub fn parse_with_algo(s: &str) -> Result<Self, ParseContentAddressError> {
        if s == "text:sha256" {
            Ok(Self::Text)
        } else if let Some(rest) = s.strip_prefix("fixed:") {
            if let Some(algo) = rest.strip_prefix("r:") {
                Ok(Self::NixArchive(algo.parse()?))
            } else if let Some(algo) = rest.strip_prefix("git:") {
                Ok(Self::Git(algo.parse()?))
            } else {
                Ok(Self::Flat(rest.parse()?))
            }
        } else {
            Err(ParseContentAddressError::InvalidForm(s.into()))
        }
    }
}

impl FromStr for ContentAddressMethodAlgorithm {
    type Err = ParseContentAddressError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "text:sha256" {
            Ok(Self::Text)
        } else if let Some(algo) = s.strip_prefix("r:") {
            Ok(Self::NixArchive(algo.parse()?))
        } else if let Some(algo) = s.strip_prefix("git:") {
            Ok(Self::Git(algo.parse()?))
        } else {
            Ok(Self::Flat(s.parse()?))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Display)]
#[cfg_attr(any(test, feature = "test"), derive(Arbitrary))]
pub enum ContentAddress {
    #[display("text:{}", _0.as_base32())]
    Text(Sha256),
    #[display("fixed:{}", _0.as_base32())]
    Flat(Hash),
    #[display("fixed:r:{}", _0.as_base32())]
    NixArchive(Hash),
    #[display("fixed:git:{}", _0.as_base32())]
    Git(Hash),
}

impl ContentAddress {
    pub fn from_hash(
        method: ContentAddressMethod,
        hash: Hash,
    ) -> Result<ContentAddress, ParseHashErrorKind> {
        Ok(match method {
            ContentAddressMethod::Text => ContentAddress::Text(hash.try_into()?),
            ContentAddressMethod::Flat => ContentAddress::Flat(hash),
            ContentAddressMethod::NixArchive => ContentAddress::NixArchive(hash),
            ContentAddressMethod::Git => ContentAddress::Git(hash),
        })
    }
    pub fn algorithm(&self) -> Algorithm {
        self.method_algorithm().algorithm()
    }
    pub fn method(&self) -> ContentAddressMethod {
        self.method_algorithm().method()
    }

    pub fn method_algorithm(&self) -> ContentAddressMethodAlgorithm {
        match self {
            ContentAddress::Text(_) => ContentAddressMethodAlgorithm::Text,
            ContentAddress::Flat(hash) => ContentAddressMethodAlgorithm::Flat(hash.algorithm()),
            ContentAddress::NixArchive(hash) => {
                ContentAddressMethodAlgorithm::NixArchive(hash.algorithm())
            }
            ContentAddress::Git(hash) => ContentAddressMethodAlgorithm::Git(hash.algorithm()),
        }
    }

    pub fn hash(&self) -> BorrowedHash<'_> {
        match self {
            ContentAddress::Text(sha256) => BorrowedHash::SHA256(sha256),
            ContentAddress::Flat(hash) => hash.borrow(),
            ContentAddress::NixArchive(hash) => hash.borrow(),
            ContentAddress::Git(hash) => hash.borrow(),
        }
    }
}

/// Raw content address representation for JSON serialization/deserialization
/// Uses SRI string format for hash to match upstream Nix JSON format
#[derive(Serialize, Deserialize)]
struct RawContentAddress {
    method: ContentAddressMethod,
    hash: Hash,
}

impl Serialize for ContentAddress {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let raw = RawContentAddress {
            method: self.method(),
            hash: self.hash().to_owned(),
        };
        raw.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ContentAddress {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        use serde::de;

        let raw = RawContentAddress::deserialize(deserializer)?;

        ContentAddress::from_hash(raw.method, raw.hash).map_err(de::Error::custom)
    }
}

impl FromStr for ContentAddress {
    type Err = ParseContentAddressError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(hash_s) = s.strip_prefix("text:") {
            let sha256 = hash_s
                .parse::<NonSRI<Sha256>>()
                .map_err(|err| {
                    ParseContentAddressError::InvalidHash(ContentAddressMethod::Text, err)
                })?
                .into_hash();
            Ok(Self::Text(sha256))
        } else if let Some(hash_s) = s.strip_prefix("fixed:r:") {
            let hash = hash_s
                .parse::<NonSRI<Hash>>()
                .map_err(|err| {
                    ParseContentAddressError::InvalidHash(ContentAddressMethod::NixArchive, err)
                })?
                .into_hash();
            Ok(Self::NixArchive(hash))
        } else if let Some(hash_s) = s.strip_prefix("fixed:git:") {
            let hash = hash_s
                .parse::<NonSRI<Hash>>()
                .map_err(|err| {
                    ParseContentAddressError::InvalidHash(ContentAddressMethod::Git, err)
                })?
                .into_hash();
            Ok(Self::Git(hash))
        } else if let Some(hash_s) = s.strip_prefix("fixed:") {
            let hash = hash_s
                .parse::<NonSRI<Hash>>()
                .map_err(|err| {
                    ParseContentAddressError::InvalidHash(ContentAddressMethod::Flat, err)
                })?
                .into_hash();
            Ok(Self::Flat(hash))
        } else {
            Err(ParseContentAddressError::InvalidForm(s.into()))
        }
    }
}

#[derive(Error, Debug, PartialEq, Clone)]
pub enum ParseContentAddressError {
    #[error("content address {0} {1}")]
    InvalidHash(ContentAddressMethod, #[source] ParseHashError),
    #[error("{0} for content address")]
    UnknownAlgorithm(
        #[from]
        #[source]
        UnknownAlgorithm,
    ),
    #[error("'{0}' is not a content address because it is not in the form '<fixed | text>:<rest>'")]
    InvalidForm(String),
}

#[cfg(test)]
mod unittests {
    use rstest::rstest;

    use super::*;
    use harmonia_utils_hash::Algorithm;

    #[rstest]
    #[case::text(
        "text:sha256:1b8m03r63zqhnjf7l5wnldhh7c134ap5vpj0850ymkq1iyzicy5s",
        ContentAddressMethod::Text,
        Algorithm::SHA256
    )]
    #[case::flat(
        "fixed:sha256:1b8m03r63zqhnjf7l5wnldhh7c134ap5vpj0850ymkq1iyzicy5s",
        ContentAddressMethod::Flat,
        Algorithm::SHA256
    )]
    #[case::recursive(
        "fixed:r:sha256:1b8m03r63zqhnjf7l5wnldhh7c134ap5vpj0850ymkq1iyzicy5s",
        ContentAddressMethod::NixArchive,
        Algorithm::SHA256
    )]
    #[case::git(
        "fixed:git:sha1:kpcd173cq987hw957sx6m0868wv3x6d9",
        ContentAddressMethod::Git,
        Algorithm::SHA1
    )]
    fn content_address_parse(
        #[case] v: &str,
        #[case] method: ContentAddressMethod,
        #[case] algo: Algorithm,
    ) {
        let s1 = "abc";
        let hash = algo.digest(s1);
        let content_address = ContentAddress::from_hash(method, hash).unwrap();

        assert_eq!(content_address.to_string(), v);
        assert_eq!(content_address, v.parse().unwrap());
    }

    #[rstest]
    #[case::text(ContentAddressMethodAlgorithm::Text, "text:sha256", "text:sha256")]
    #[case::flat_md5(
        ContentAddressMethodAlgorithm::Flat(Algorithm::MD5),
        "fixed:md5",
        "md5"
    )]
    #[case::flat_sha1(
        ContentAddressMethodAlgorithm::Flat(Algorithm::SHA1),
        "fixed:sha1",
        "sha1"
    )]
    #[case::flat_sha256(
        ContentAddressMethodAlgorithm::Flat(Algorithm::SHA256),
        "fixed:sha256",
        "sha256"
    )]
    #[case::flat_sha512(
        ContentAddressMethodAlgorithm::Flat(Algorithm::SHA512),
        "fixed:sha512",
        "sha512"
    )]
    #[case::flat_blake3(
        ContentAddressMethodAlgorithm::Flat(Algorithm::BLAKE3),
        "fixed:blake3",
        "blake3"
    )]
    #[case::nar_md5(
        ContentAddressMethodAlgorithm::NixArchive(Algorithm::MD5),
        "fixed:r:md5",
        "r:md5"
    )]
    #[case::nar_sha1(
        ContentAddressMethodAlgorithm::NixArchive(Algorithm::SHA1),
        "fixed:r:sha1",
        "r:sha1"
    )]
    #[case::nar_sha256(
        ContentAddressMethodAlgorithm::NixArchive(Algorithm::SHA256),
        "fixed:r:sha256",
        "r:sha256"
    )]
    #[case::nar_sha512(
        ContentAddressMethodAlgorithm::NixArchive(Algorithm::SHA512),
        "fixed:r:sha512",
        "r:sha512"
    )]
    #[case::nar_blake3(
        ContentAddressMethodAlgorithm::NixArchive(Algorithm::BLAKE3),
        "fixed:r:blake3",
        "r:blake3"
    )]
    #[case::git_sha1(
        ContentAddressMethodAlgorithm::Git(Algorithm::SHA1),
        "fixed:git:sha1",
        "git:sha1"
    )]
    #[case::git_sha256(
        ContentAddressMethodAlgorithm::Git(Algorithm::SHA256),
        "fixed:git:sha256",
        "git:sha256"
    )]
    fn method_algorithm_render_parse(
        #[case] cama: ContentAddressMethodAlgorithm,
        #[case] with_algo: &str,
        #[case] aterm: &str,
    ) {
        assert_eq!(cama.render_with_algo(), with_algo);
        assert_eq!(
            ContentAddressMethodAlgorithm::parse_with_algo(with_algo).unwrap(),
            cama
        );

        assert_eq!(cama.to_string(), aterm);
        assert_eq!(
            aterm.parse::<ContentAddressMethodAlgorithm>().unwrap(),
            cama
        );
    }

    /// The worker-protocol parser must not accept the ATerm form.
    #[rstest]
    #[case("r:sha256")]
    #[case("sha256")]
    #[case("git:sha1")]
    #[case("text:sha1")]
    #[case("fixed:sha3")]
    #[case("fixed:r:sha3")]
    #[case("fixed:git:sha3")]
    fn method_algorithm_parse_with_algo_rejects(#[case] value: &str) {
        ContentAddressMethodAlgorithm::parse_with_algo(value).unwrap_err();
    }

    #[rstest]
    #[case("sha3")]
    #[case("r:sha3")]
    #[case("git:sha3")]
    fn method_algorithm_parse_with_unknown_algo_rejects(#[case] value: &str) {
        value.parse::<ContentAddressMethodAlgorithm>().unwrap_err();
    }

    #[rstest]
    #[case::text(
        ContentAddressMethodAlgorithm::Text,
        r#"{"method":"text","hashAlgo":"sha256"}"#
    )]
    #[case::flat(
        ContentAddressMethodAlgorithm::Flat(Algorithm::SHA512),
        r#"{"method":"flat","hashAlgo":"sha512"}"#
    )]
    #[case::nar(
        ContentAddressMethodAlgorithm::NixArchive(Algorithm::SHA256),
        r#"{"method":"nar","hashAlgo":"sha256"}"#
    )]
    #[case::git(
        ContentAddressMethodAlgorithm::Git(Algorithm::SHA1),
        r#"{"method":"git","hashAlgo":"sha1"}"#
    )]
    fn method_algorithm_json_roundtrip(
        #[case] cama: ContentAddressMethodAlgorithm,
        #[case] json: &str,
    ) {
        assert_eq!(serde_json::to_string(&cama).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<ContentAddressMethodAlgorithm>(json).unwrap(),
            cama
        );
    }

    #[rstest]
    #[should_panic = "content address text hash 'sha256:1b8m03r63zqhnjf7l5wnldhh7c134ap5vpj0850ymkq1iyzicy5' has wrong length for hash type 'sha256'"]
    #[case("text:sha256:1b8m03r63zqhnjf7l5wnldhh7c134ap5vpj0850ymkq1iyzicy5")]
    #[should_panic = "content address fixed hash 'sha256:1b8m03r63zqhnjf7l5wnldhh7c134ap5vpj0850ymkq1iyzicy5' has wrong length for hash type 'sha256'"]
    #[case("fixed:sha256:1b8m03r63zqhnjf7l5wnldhh7c134ap5vpj0850ymkq1iyzicy5")]
    #[should_panic = "content address fixed:r hash 'sha256:1b8m03r63zqhnjf7l5wnldhh7c134ap5vpj0850ymkq1iyzicy5' has wrong length for hash type 'sha256'"]
    #[case("fixed:r:sha256:1b8m03r63zqhnjf7l5wnldhh7c134ap5vpj0850ymkq1iyzicy5")]
    #[should_panic = "content address fixed:git hash 'sha1:kpcd173cq987hw957sx6m0868wv3x6d' has wrong length for hash type 'sha1'"]
    #[case("fixed:git:sha1:kpcd173cq987hw957sx6m0868wv3x6d")]
    #[should_panic = "'test:sha256:1b8m03r63zqhnjf7l5wnldhh7c134ap5vpj0850ymkq1iyzicy5' is not a content address because it is not in the form '<fixed | text>:<rest>'"]
    #[case("test:sha256:1b8m03r63zqhnjf7l5wnldhh7c134ap5vpj0850ymkq1iyzicy5")]
    #[should_panic = "'test-12345' is not a content address because it is not in the form '<fixed | text>:<rest>'"]
    #[case("test-12345")]
    #[should_panic = "content address text hash 'sha1:kpcd173cq987hw957sx6m0868wv3x6d9' should have type 'sha256' but got 'sha1'"]
    #[case("text:sha1:kpcd173cq987hw957sx6m0868wv3x6d9")]
    fn test_content_address_error(#[case] value: &str) {
        let actual = value.parse::<ContentAddress>().unwrap_err();
        panic!("{actual}");
    }

    /*
    #[rstest]
    #[case(ContentAddressMethod::Text, "text:")]
    #[case(ContentAddressMethod::Flat, "")]
    #[case(ContentAddressMethod::NixArchive, "r:")]
    fn content_address_method_parse(#[case] method: ContentAddressMethod, #[case] value: &str) {
        assert_eq!(method.to_string(), value);
        let actual = value.parse::<ContentAddressMethod>().unwrap();
        assert_eq!(actual, method);
    }
    */

    #[rstest]
    #[case(ContentAddressMethodAlgorithm::Text, "text:sha256")]
    #[case(ContentAddressMethodAlgorithm::Flat(Algorithm::MD5), "md5")]
    #[case(ContentAddressMethodAlgorithm::Flat(Algorithm::SHA1), "sha1")]
    #[case(ContentAddressMethodAlgorithm::Flat(Algorithm::SHA256), "sha256")]
    #[case(ContentAddressMethodAlgorithm::Flat(Algorithm::SHA512), "sha512")]
    #[case(ContentAddressMethodAlgorithm::NixArchive(Algorithm::MD5), "r:md5")]
    #[case(ContentAddressMethodAlgorithm::NixArchive(Algorithm::SHA1), "r:sha1")]
    #[case(
        ContentAddressMethodAlgorithm::NixArchive(Algorithm::SHA256),
        "r:sha256"
    )]
    #[case(
        ContentAddressMethodAlgorithm::NixArchive(Algorithm::SHA512),
        "r:sha512"
    )]
    fn content_address_method_algo_parse(
        #[case] method: ContentAddressMethodAlgorithm,
        #[case] value: &str,
    ) {
        assert_eq!(method.to_string(), value);
        let actual = value.parse::<ContentAddressMethodAlgorithm>().unwrap();
        assert_eq!(actual, method);
    }

    proptest::proptest! {
        #[test]
        fn proptest_content_address_display_parse(ca in proptest::prelude::any::<ContentAddress>()) {
            let s = ca.to_string();
            proptest::prop_assert_eq!(s.parse::<ContentAddress>().unwrap(), ca);
        }

        #[test]
        fn proptest_method_algo_display_parse(
            ma in proptest::prelude::any::<ContentAddressMethodAlgorithm>(),
        ) {
            let s = ma.to_string();
            proptest::prop_assert_eq!(s.parse::<ContentAddressMethodAlgorithm>().unwrap(), ma);
        }
    }
}
