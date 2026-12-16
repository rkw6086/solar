//! Identify an installed *digest*, never today's value of a moving tag.
//! Anonymous pull scope is fixed. No kubeconfig data, credentials, deployment
//! names or namespace names are sent to the registry.
use super::{REPOSITORY, SpriteWorkload, commit};
use futures::{StreamExt, stream};
use reqwest::{Client, Response, Url, header};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap},
    time::Duration,
};
use tokio::time::timeout;

const TOKEN: &str =
    "https://ghcr.io/token?service=ghcr.io&scope=repository:rkw6086/solar-sprite:pull";
const ROOT: &str = "https://ghcr.io/v2/rkw6086/solar-sprite";
const ACCEPT: &str = concat!(
    "application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, ",
    "application/vnd.docker.distribution.manifest.list.v2+json, ",
    "application/vnd.docker.distribution.manifest.v2+json"
);
const LABEL: &str = "org.opencontainers.image.revision";
const MAX_DIGESTS: usize = 16;

fn digest(s: &str) -> Option<&str> {
    let hex = s.strip_prefix("sha256:")?;
    (hex.len() == 64
        && hex
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()))
    .then_some(s)
}

fn pinned(image: &str) -> Option<&str> {
    if !super::official_image(image) {
        return None;
    }
    digest(image.split_once('@')?.1)
}

pub(super) fn floating(w: &SpriteWorkload) -> bool {
    w.ready && w.image.strip_prefix(REPOSITORY) == Some(":beta")
}

fn controller<'a>(resource: &'a Value, kind: &str) -> Option<&'a str> {
    resource["metadata"]["ownerReferences"]
        .as_array()?
        .iter()
        .find(|r| r["controller"] == true && r["kind"] == kind)?["uid"]
        .as_str()
}

fn pod_digest(resources: &[Value], w: &SpriteWorkload) -> Option<String> {
    let live = |v: &Value, kind: &str| {
        v["kind"] == kind
            && v["metadata"]["namespace"] == w.namespace
            && v["metadata"]["deletionTimestamp"].is_null()
    };
    let replicas = resources
        .iter()
        .filter(|r| live(r, "ReplicaSet") && controller(r, "Deployment") == Some(w.uid.as_str()))
        .filter_map(|r| r["metadata"]["uid"].as_str())
        .collect::<BTreeSet<_>>();
    let mut matching = resources.iter().filter(|p| {
        live(p, "Pod")
            && p["status"]["phase"] == "Running"
            && controller(p, "ReplicaSet").is_some_and(|id| replicas.contains(id))
    });
    let pod = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    let selected = pod["spec"]["containers"]
        .as_array()?
        .iter()
        .find(|c| c["name"] == "sprite")?;
    if selected["image"] != w.image {
        return None;
    }
    let id = pod["status"]["containerStatuses"]
        .as_array()?
        .iter()
        .find(|s| s["name"] == "sprite" && s["ready"] == true)?["imageID"]
        .as_str()?;
    pinned(id.strip_prefix("docker-pullable://").unwrap_or(id)).map(str::to_owned)
}

fn candidates(rows: &[SpriteWorkload], resources: &[Value]) -> HashMap<String, Vec<usize>> {
    let mut result = HashMap::<String, Vec<usize>>::new();
    for (i, w) in rows.iter().enumerate() {
        let reference = if floating(w) {
            pod_digest(resources, w)
        } else {
            pinned(&w.image).map(str::to_owned)
        };
        if let Some(id) = reference
            && (result.len() < MAX_DIGESTS || result.contains_key(&id))
        {
            result.entry(id).or_default().push(i);
        }
    }
    result
}

fn set_version(row: &mut SpriteWorkload, revision: &str, current: &str, ancestors: &str) {
    row.version_differs = revision != current;
    row.upgrade_available =
        row.version_differs && ancestors.split_ascii_whitespace().any(|a| a == revision);
}

pub(super) async fn resolve(rows: &mut [SpriteWorkload], resources: &[Value]) {
    let Some(current) = option_env!("SOLAR_SOURCE_COMMIT").filter(|s| commit(s)) else {
        return;
    };
    let ancestors = option_env!("SOLAR_ANCESTOR_COMMITS").unwrap_or_default();
    let unique = candidates(rows, resources);
    if unique.is_empty() {
        return;
    }
    // Discovery is best effort. Keep already resolved entries on timeout.
    let _ = timeout(Duration::from_secs(12), async {
        let Some(registry) = Registry::anonymous().await else {
            return;
        };
        let mut lookups = stream::iter(unique)
            .map(|(id, indices)| {
                let registry = &registry;
                async move {
                    let result = revision(id, |kind, key| registry.fetch(kind, key)).await;
                    (indices, result)
                }
            })
            .buffer_unordered(4);
        while let Some((indices, result)) = lookups.next().await {
            if let Some(sha) = result {
                for idx in indices {
                    set_version(&mut rows[idx], &sha, current, ancestors);
                }
            }
        }
    })
    .await;
}

async fn revision<F, Fut>(reference: String, fetch: F) -> Option<String>
where
    F: Fn(&'static str, String) -> Fut,
    Fut: Future<Output = Option<Value>>,
{
    let mut document = fetch("manifests", reference).await?;
    // Docker and OCI indexes can contain attestations in addition to images.
    for depth in 0..=1 {
        if document["schemaVersion"] != 2 {
            return None;
        }
        if let Some(sha) = document["annotations"][LABEL]
            .as_str()
            .filter(|s| commit(s))
        {
            return Some(sha.to_owned());
        }
        if let Some(manifests) = document["manifests"].as_array() {
            if depth > 0 {
                return None;
            }
            let linux = manifests.iter().find(|entry| {
                entry["platform"]["os"] == "linux"
                    && matches!(
                        entry["platform"]["architecture"].as_str(),
                        Some("amd64" | "arm64")
                    )
            })?;
            document = fetch("manifests", digest(linux["digest"].as_str()?)?.to_owned()).await?;
        } else {
            let id = digest(document["config"]["digest"].as_str()?)?;
            let config = fetch("blobs", id.to_owned()).await?;
            return config["config"]["Labels"][LABEL]
                .as_str()
                .filter(|s| commit(s))
                .map(str::to_owned);
        }
    }
    None
}

async fn bounded(mut response: Response, limit: usize) -> Option<Vec<u8>> {
    if response.status() != reqwest::StatusCode::OK
        || response
            .content_length()
            .is_some_and(|len| len > limit as u64)
    {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > limit - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some(bytes)
}

fn verified(id: &str, bytes: &[u8]) -> Option<Value> {
    if format!("sha256:{:x}", Sha256::digest(bytes)) != id {
        return None;
    }
    serde_json::from_slice(bytes).ok()
}

fn cdn(location: &str) -> Option<Url> {
    let u = Url::parse(location).ok()?;
    (u.scheme() == "https"
        && u.host_str() == Some("pkg-containers.githubusercontent.com")
        && u.port().is_none()
        && u.username().is_empty()
        && u.password().is_none())
    .then_some(u)
}

struct Registry {
    client: Client,
    token: header::HeaderValue,
}

impl Registry {
    async fn anonymous() -> Option<Self> {
        let client = Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(5))
            .user_agent("Solar")
            .build()
            .ok()?;
        let bytes = bounded(client.get(TOKEN).send().await.ok()?, 16_384).await?;
        let auth: Value = serde_json::from_slice(&bytes).ok()?;
        let mut token =
            header::HeaderValue::from_str(&format!("Bearer {}", auth["token"].as_str()?)).ok()?;
        token.set_sensitive(true);
        Some(Self { client, token })
    }

    async fn fetch(&self, kind: &str, key: String) -> Option<Value> {
        let id = digest(&key)?;
        let mut response = self
            .client
            .get(format!("{ROOT}/{kind}/{id}"))
            .header(header::ACCEPT, ACCEPT)
            .header(header::AUTHORIZATION, self.token.clone())
            .send()
            .await
            .ok()?;
        if kind == "blobs" && response.status().is_redirection() {
            let url = cdn(response.headers().get(header::LOCATION)?.to_str().ok()?)?;
            // Never send the pull token to the CDN, even on a redirect.
            response = self.client.get(url).send().await.ok()?;
        }
        let bytes = bounded(response, 512 * 1024).await?;
        verified(id, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn row(image: String) -> SpriteWorkload {
        SpriteWorkload {
            context: "lab".into(),
            namespace: "ns".into(),
            name: "nova".into(),
            image,
            uid: "d".into(),
            ready: true,
            upgrade_available: false,
            version_differs: true,
            helm_managed: true,
            needs_pairing: false,
        }
    }

    #[test]
    fn pull_scope_is_strict_and_only_confirmed_commits_generate_offers() {
        let digest = format!("sha256:{}", "1".repeat(64));
        let mut sprite = row(format!("{REPOSITORY}@{digest}"));
        assert!(pinned(&format!("foreign.invalid/solar-sprite@{digest}")).is_none());
        assert!(pinned(&format!("{REPOSITORY}@{digest}#fragment")).is_none());
        assert!(pinned(&format!("{REPOSITORY}@sha256:bad")).is_none());
        assert!(cdn("https://pkg-containers.githubusercontent.com/content").is_some());
        for bad in [
            "http://pkg-containers.githubusercontent.com",
            "https://pkg-containers.githubusercontent.com.evil.invalid/",
            "https://evil.invalid@pkg-containers.githubusercontent.com/",
            "https://pkg-containers.githubusercontent.com:8443",
        ] {
            assert!(cdn(bad).is_none());
        }
        let current = "1".repeat(40);
        let ancestor = "2".repeat(40);
        set_version(&mut sprite, &current, &current, &ancestor);
        assert!(!sprite.version_differs && !sprite.upgrade_available);
        set_version(&mut sprite, &ancestor, &current, &ancestor);
        assert!(sprite.version_differs && sprite.upgrade_available);
        set_version(&mut sprite, &ancestor, &current, "");
        assert!(sprite.version_differs && !sprite.upgrade_available);
    }

    #[test]
    fn deduplicate_only_known_digests_and_require_running_beta_owner_chain() {
        let id = format!("sha256:{}", "a".repeat(64));
        let rows = [
            row(format!("{REPOSITORY}@{id}")),
            row(format!("{REPOSITORY}:beta")),
            row(format!("{REPOSITORY}:1.0.0@{id}")),
        ];
        assert_eq!(candidates(&rows, &[])[&id], vec![0, 2]);
        let mut resources = [
            json!({"kind":"ReplicaSet","metadata":{"namespace":"ns","uid":"rs","ownerReferences":[{"kind":"Deployment","uid":"d","controller":true}]}}),
            json!({"kind":"Pod","metadata":{"namespace":"ns","ownerReferences":[{"kind":"ReplicaSet","uid":"rs","controller":true}]},
                "spec":{"containers":[{"name":"sprite","image":rows[1].image}]},
                "status":{"phase":"Running","containerStatuses":[{"name":"sprite","ready":true,"imageID":format!("docker-pullable://{REPOSITORY}@{id}")}]}}),
        ];
        let unique = candidates(&rows, &resources);
        assert_eq!(unique.len(), 1);
        assert_eq!(unique[&id], vec![0, 1, 2]);
        resources[0]["metadata"]["ownerReferences"][0]["uid"] = json!("elsewhere");
        assert_eq!(candidates(&rows, &resources)[&id], vec![0, 2]);
    }

    #[tokio::test]
    async fn hash_verified_index_manifest_and_config_recover_a_real_revision() {
        let sha = "c".repeat(40);
        let address = |v: &Value| format!("sha256:{:x}", Sha256::digest(v.to_string()));
        let config = json!({"config":{"Labels":{(LABEL):sha}}});
        let child = json!({"schemaVersion":2,"config":{"digest":address(&config)}});
        let index = json!({"schemaVersion":2,"manifests":[
            {"platform":{"os":"unknown","architecture":"unknown"}},
            {"platform":{"os":"linux","architecture":"amd64"},"digest":address(&child)}
        ]});
        let docs = HashMap::from([
            (("manifests", address(&index)), index.to_string()),
            (("manifests", address(&child)), child.to_string()),
            (("blobs", address(&config)), config.to_string()),
        ]);
        let lookup = |kind, id: String| {
            std::future::ready(
                docs.get(&(kind, id.clone()))
                    .and_then(|doc| verified(&id, doc.as_bytes())),
            )
        };
        assert_eq!(revision(address(&index), lookup).await, Some(sha.clone()));
        assert_eq!(revision(address(&child), lookup).await, Some(sha.clone()));
        assert!(revision("unknown".into(), lookup).await.is_none());
        assert!(verified(&address(&config), b"{}").is_none());
        let annotated = json!({"schemaVersion":2,"annotations":{(LABEL):sha}});
        assert_eq!(
            revision(address(&annotated), |_, _| std::future::ready(Some(
                annotated.clone()
            )))
            .await,
            Some(sha)
        );
    }
}
