// SPDX-License-Identifier: AGPL-3.0-only
//! The architecture of a pinned image that Incus does not hold yet, read from its image
//! server's simplestreams metadata: the index (`/streams/v1/index.json`) names the products
//! files, and a product lists its architecture and, for each build, the fingerprints Incus gives
//! the images made from it (issue #84: a pin is checked before anything is created).
//!
//! Only `https://` servers are read, with the system's trust store and `APELORA_CA_BUNDLE`
//! (`apelora_tls::outbound`), a time limit and a size limit, and without following redirects:
//! the server named in a spec (or its mirror) answers itself, so a caller cannot point the
//! request at another host. A fingerprint's architecture never changes, so what was found is
//! kept for the life of the process.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

/// The largest metadata file read (the public server's products file is about 1.3 MB).
const MAX_BYTES: usize = 16 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);

/// (server, fingerprint) → architecture, for fingerprints already found.
static FOUND: Mutex<Option<HashMap<(String, String), String>>> = Mutex::new(None);

/// The architecture, as Incus names it, of the image `fingerprint` on the simplestreams server
/// `server`; `Err` with a short reason when the server cannot be read or does not list it.
pub(crate) async fn architecture(server: &str, fingerprint: &str) -> Result<String, String> {
    let server = server.trim_end_matches('/');
    let key = (server.to_owned(), fingerprint.to_owned());
    if let Some(a) = FOUND
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&key))
    {
        return Ok(a.clone());
    }
    if !server.starts_with("https://") {
        return Err(format!("{server} is not an https:// server"));
    }
    let http = apelora_tls::outbound(reqwest::Client::builder())
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;
    let index = fetch(&http, &format!("{server}/streams/v1/index.json")).await?;
    for path in products_files(&index) {
        let products = fetch(&http, &format!("{server}/{path}")).await?;
        if let Some(a) = architecture_in(&products, fingerprint) {
            FOUND
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_with(HashMap::new)
                .insert(key, a.clone());
            return Ok(a);
        }
    }
    Err(format!("{server} does not list image {fingerprint}"))
}

async fn fetch(http: &reqwest::Client, url: &str) -> Result<Value, String> {
    let mut res = http
        .get(url)
        .send()
        .await
        .map_err(|e| format!("GET {url}: {e}"))?;
    if !res.status().is_success() {
        return Err(format!("GET {url}: HTTP {}", res.status().as_u16()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|e| format!("GET {url}: {e}"))? {
        if body.len() + chunk.len() > MAX_BYTES {
            return Err(format!("GET {url}: larger than {MAX_BYTES} bytes"));
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|e| format!("GET {url}: {e}"))
}

/// The products files an index names for image downloads, as paths relative to the server.
fn products_files(index: &Value) -> Vec<String> {
    index["index"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
        .filter(|e| e["datatype"] == "image-downloads")
        .filter_map(|e| e["path"].as_str())
        // Relative paths only: the metadata cannot send the request to another server.
        .filter(|p| !p.starts_with('/') && !p.contains("://") && !p.contains(".."))
        .map(str::to_owned)
        .collect()
}

/// The architecture of the product one of whose builds has an item that gives this fingerprint:
/// a `combined_…sha256` field (an image made of the metadata tarball and one root file system
/// or disk), or the `sha256` of a single-file image (`…combined.tar.gz`).
fn architecture_in(products: &Value, fingerprint: &str) -> Option<String> {
    let gives = |item: &Value| {
        item.as_object().is_some_and(|o| {
            o.iter().any(|(k, v)| {
                k.starts_with("combined_") && k.ends_with("sha256") && v == fingerprint
            }) || (o
                .get("ftype")
                .and_then(Value::as_str)
                .is_some_and(|t| t.ends_with("combined.tar.gz"))
                && o.get("sha256").is_some_and(|v| v == fingerprint))
        })
    };
    products["products"]
        .as_object()?
        .values()
        .find(|p| {
            p["versions"]
                .as_object()
                .into_iter()
                .flat_map(|v| v.values())
                .filter_map(|v| v["items"].as_object())
                .any(|items| items.values().any(gives))
        })
        .and_then(|p| p["arch"].as_str())
        .and_then(incus_name)
}

/// The Incus name of an architecture as a simplestreams server writes it (distribution names
/// such as `amd64`, or the kernel's own).
fn incus_name(arch: &str) -> Option<String> {
    let name = match arch {
        "amd64" => "x86_64",
        "arm64" => "aarch64",
        "armhf" => "armv7l",
        "armel" => "armv6l",
        "i386" => "i686",
        "ppc64el" => "ppc64le",
        "loong64" => "loongarch64",
        other => other,
    };
    apelora_domain::ARCHITECTURES
        .contains(&name)
        .then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ARM_CT: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const ARM_VM: &str = "2222222222222222222222222222222222222222222222222222222222222222";
    const X86_ONE_FILE: &str = "3333333333333333333333333333333333333333333333333333333333333333";

    /// Our own minimal products file: one product per architecture, as the format lays it out.
    fn products() -> Value {
        json!({ "products": {
            "distro:1:arm64:default": { "arch": "arm64", "versions": { "20261210": { "items": {
                "meta.tar.xz": { "ftype": "incus.tar.xz", "sha256": "0".repeat(64),
                                 "combined_squashfs_sha256": ARM_CT,
                                 "combined_disk-kvm-img_sha256": ARM_VM },
                "root.squashfs": { "ftype": "squashfs", "sha256": "4".repeat(64) } } } } },
            "distro:1:amd64:default": { "arch": "amd64", "versions": { "20261210": { "items": {
                "image.tar.gz": { "ftype": "incus_combined.tar.gz", "sha256": X86_ONE_FILE } } } } }
        } })
    }

    #[test]
    fn a_fingerprint_is_found_in_its_products_build_and_named_as_incus_names_it() {
        let p = products();
        assert_eq!(architecture_in(&p, ARM_CT).as_deref(), Some("aarch64"));
        assert_eq!(architecture_in(&p, ARM_VM).as_deref(), Some("aarch64"));
        assert_eq!(architecture_in(&p, X86_ONE_FILE).as_deref(), Some("x86_64"));
        // A part of an image is not an image; an unknown fingerprint is not guessed.
        assert_eq!(architecture_in(&p, &"4".repeat(64)), None);
        assert_eq!(architecture_in(&p, &"0".repeat(64)), None);
        assert_eq!(architecture_in(&json!({}), ARM_CT), None);
        assert_eq!(incus_name("ppc64el").as_deref(), Some("ppc64le"));
        assert_eq!(incus_name("x86_64").as_deref(), Some("x86_64"));
        assert_eq!(incus_name("vax"), None);
    }

    #[test]
    fn only_relative_image_download_files_of_the_index_are_read() {
        let index = json!({ "index": {
            "images": { "datatype": "image-downloads", "path": "streams/v1/images.json" },
            "other": { "datatype": "content-download", "path": "streams/v1/other.json" },
            "away": { "datatype": "image-downloads", "path": "https://elsewhere.example/x.json" },
            "up": { "datatype": "image-downloads", "path": "../x.json" }
        } });
        assert_eq!(products_files(&index), vec!["streams/v1/images.json"]);
    }
}
