//! Desktop-only, explicit Kubernetes deployment of a single Solar Orbit.
//! kubectl owns context selection and authentication. Neither a kubeconfig nor
//! cluster credentials, raw Deployment specs or CLI diagnostics go to the UI.
#[path = "kubernetes_registry.rs"]
mod registry;

use crate::relay_connections::{ConnectedRelay, RelayConnections};
use semver::Version;
use serde::Serialize;
use serde_json::{Value, json};
use solar_relay_client::active_device;
use solar_relay_protocol::{PublicDevice, Role};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    path::PathBuf,
    process::Stdio,
    time::Duration,
};
use tauri::{State, WebviewWindow};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

const REPOSITORY: &str = "ghcr.io/rkw6086/solar-orbit";
const SELECTOR: &str = "app.kubernetes.io/name=solar,app.kubernetes.io/component=orbit";
const OWNER: &str = "net.solar.orbits/relay-owner";
const PENDING: &str = "net.solar.orbits/enrollment-pending";
const CLI_LIMIT: u64 = 8 * 1024 * 1024;
const INVALID: &str =
    "The selected Solar Orbit changed. Refresh the Kubernetes list and try again.";
const UNAVAILABLE: &str = "Install an official Solar release or beta to manage Orbit images.";

#[derive(Serialize)]
pub(crate) struct Contexts {
    contexts: Vec<String>,
    current: Option<String>,
    image: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OrbitWorkload {
    context: String,
    namespace: String,
    name: String,
    image: String,
    uid: String,
    ready: bool,
    upgrade_available: bool,
    version_differs: bool,
    helm_managed: bool,
    needs_pairing: bool,
}

fn main_window(window: &WebviewWindow) -> Result<(), String> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err("Open the main Solar window to manage Kubernetes.".into())
    }
}

#[tauri::command]
pub(crate) async fn kubernetes_contexts(window: WebviewWindow) -> Result<Contexts, String> {
    main_window(&window)?;
    let image = target_image();
    let Some(cli) = Kubectl::find().await else {
        return Ok(Contexts {
            contexts: vec![],
            current: None,
            image,
        });
    };
    let contexts = cli.contexts().await?;
    let current = cli
        .run(&["config", "current-context"], None)
        .await
        .ok()
        .and_then(|data| String::from_utf8(data).ok())
        .map(|value| value.trim_end_matches(['\n', '\r']).to_owned())
        .filter(|value| contexts.contains(value));
    Ok(Contexts {
        contexts,
        current,
        image,
    })
}

#[tauri::command]
pub(crate) async fn kubernetes_orbits(
    window: WebviewWindow,
    context: String,
    namespace: String,
) -> Result<Vec<OrbitWorkload>, String> {
    main_window(&window)?;
    Kubectl::select(&context, &namespace, true)
        .await?
        .list()
        .await
}

#[tauri::command]
pub(crate) async fn kubernetes_upgrade_orbit(
    window: WebviewWindow,
    context: String,
    namespace: String,
    name: String,
    uid: String,
    image: String,
) -> Result<OrbitWorkload, String> {
    main_window(&window)?;
    let target = target_image().ok_or(UNAVAILABLE)?;
    Kubectl::select(&context, &namespace, false)
        .await?
        .upgrade(&name, &uid, &image, &target)
        .await
}

#[tauri::command]
pub(crate) async fn kubernetes_deploy_orbit(
    window: WebviewWindow,
    connections: State<'_, RelayConnections>,
    remote: State<'_, crate::relay_remote::RelayRemote>,
    context: String,
    namespace: String,
    name: String,
    relay_id: String,
    uid: Option<String>,
    continue_unknown: Option<bool>,
) -> Result<OrbitWorkload, String> {
    main_window(&window)?;
    let target = target_image().ok_or(UNAVAILABLE)?;
    if !label(&name, 52) {
        return Err(
            "Use 1–52 lowercase letters, digits or interior hyphens for the deployment name."
                .into(),
        );
    }
    let cluster = Kubectl::select(&context, &namespace, false).await?;
    let owner = connections
        .connected_relays(&Default::default())
        .await?
        .into_iter()
        .find(|c| c.trust.audience == relay_id && c.relay.identity.public() == &c.trust.owner)
        .ok_or("Choose a Relay owned by this desktop to enroll a new Orbit.")?;
    remote
        .refuse_prerename_membership(&relay_id, Role::Orbit, continue_unknown.unwrap_or(false))
        .await?;
    // Check reachability and signed owner identity before creating resources.
    owner_roster(&owner).await?;
    cluster.deploy(&name, &target, &owner, uid.as_deref()).await
}

fn commit(hash: &str) -> bool {
    hash.len() == 40
        && hash
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn target_image() -> Option<String> {
    image_for_build(
        env!("SOLAR_BUILD_CHANNEL"),
        option_env!("SOLAR_SOURCE_COMMIT")?,
        option_env!("SOLAR_SOURCE_MODIFIED")?,
    )
}

fn image_for_build(channel: &str, hash: &str, modified: &str) -> Option<String> {
    if !commit(hash) || modified != "false" {
        return None;
    }
    match channel {
        "release" => Some(format!("{REPOSITORY}:{}", env!("CARGO_PKG_VERSION"))),
        "beta" => Some(format!("{REPOSITORY}:sha-{hash}")),
        _ => None,
    }
}

fn label(s: &str, limit: usize) -> bool {
    !s.is_empty()
        && s.len() <= limit
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn deployment_name(name: &str) -> bool {
    name.len() <= 253 && name.split('.').all(|s| label(s, 63))
}

fn official_image(image: &str) -> bool {
    let Some(suffix) = image.strip_prefix(REPOSITORY) else {
        return false;
    };
    let tag = if let Some((tag, digest)) = suffix.split_once("@sha256:") {
        if digest.len() != 64 || !digest.bytes().all(|c| c.is_ascii_hexdigit()) {
            return false;
        }
        if tag.is_empty() {
            return true;
        }
        tag
    } else {
        suffix
    };
    tag.strip_prefix(':').is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_'))
    })
}

// Ordering of arbitrary Git hashes is unknown. Only actual ancestors and
// strictly older release versions qualify for an unsolicited upgrade offer.
fn comparison(current: &str, target: Option<&str>, ancestors: &str) -> (bool, bool) {
    let Some(target) = target.filter(|t| *t != current) else {
        return (false, false);
    };
    let version = |image: &str| {
        image
            .split_once(':')
            .and_then(|(_, tag)| Version::parse(tag).ok())
    };
    if let (Some(old), Some(new)) = (version(current), version(target)) {
        return (old < new, old < new);
    }
    let earlier = current
        .strip_prefix(REPOSITORY)
        .and_then(|suffix| suffix.strip_prefix(":sha-"))
        .is_some_and(|sha| {
            commit(sha) && ancestors.split_ascii_whitespace().any(|known| known == sha)
        });
    (earlier, true)
}

struct Kubectl {
    binary: PathBuf,
    environment: BTreeMap<OsString, OsString>,
}

struct Cluster {
    cli: Kubectl,
    context: String,
    namespace: String,
}

async fn read_bounded(
    stream: impl tokio::io::AsyncRead + Unpin,
    limit: u64,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    stream
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| "Could not read the kubectl response.")?;
    if bytes.len() as u64 > limit {
        return Err("Kubernetes returned too much data. Choose a specific namespace.".into());
    }
    Ok(bytes)
}

impl Kubectl {
    async fn find() -> Option<Self> {
        #[cfg(target_os = "macos")]
        let environment = solar_tools::account_command_environment()
            .await
            .unwrap_or_default();
        #[cfg(not(target_os = "macos"))]
        let environment = BTreeMap::new();
        let path = environment
            .get(OsStr::new("PATH"))
            .cloned()
            .or_else(|| std::env::var_os("PATH"))?;
        let mut paths: Vec<_> = std::env::split_paths(&path)
            .filter(|p| p.is_absolute())
            .collect();
        if cfg!(unix) {
            for bin in [
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/usr/bin",
                "/snap/bin",
            ] {
                paths.push(bin.into());
            }
        }
        let exe = if cfg!(windows) {
            "kubectl.exe"
        } else {
            "kubectl"
        };
        let binary = paths.iter().map(|p| p.join(exe)).find(|p| p.is_file())?;
        let mut environment = environment;
        environment.insert("PATH".into(), std::env::join_paths(paths).ok()?);
        Some(Self {
            binary,
            environment,
        })
    }

    async fn contexts(&self) -> Result<Vec<String>, String> {
        // This local operation does not need the API server or an exec plugin.
        let bytes = self
            .run(&["config", "get-contexts", "-o", "name"], None)
            .await?;
        let data =
            String::from_utf8(bytes).map_err(|_| "Could not read Kubernetes context names.")?;
        Ok(data
            .lines()
            .filter(|s| !s.is_empty() && !s.contains(char::is_control))
            .map(str::to_owned)
            .collect())
    }

    async fn select(context: &str, namespace: &str, all: bool) -> Result<Cluster, String> {
        if !(label(namespace, 63) || all && namespace.is_empty()) {
            return Err("Select an existing Kubernetes namespace.".into());
        }
        let cli = Self::find()
            .await
            .ok_or("Install kubectl and configure a context first.")?;
        if !cli.contexts().await?.iter().any(|s| s == context) {
            return Err("Refresh Kubernetes and select a configured context.".into());
        }
        Ok(Cluster {
            cli,
            context: context.to_owned(),
            namespace: namespace.to_owned(),
        })
    }

    async fn run(&self, args: &[&str], input: Option<&Value>) -> Result<Vec<u8>, String> {
        let mut cmd = Command::new(&self.binary);
        cmd.envs(&self.environment)
            .args(args)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        let mut child = cmd.spawn().map_err(|_| "Could not launch kubectl.")?;
        let limit = if args.first() == Some(&"rollout") {
            135
        } else {
            30
        };
        timeout(Duration::from_secs(limit), async {
            if let Some(value) = input {
                let mut stdin = child.stdin.take().ok_or("kubectl input unavailable.")?;
                stdin.write_all(value.to_string().as_bytes()).await.map_err(|_| "Could not send data to kubectl.")?;
            }
            let stdout = child.stdout.take().ok_or("kubectl output unavailable.")?;
            let stderr = child.stderr.take().ok_or("kubectl diagnostics unavailable.")?;
            let (output, err) = tokio::try_join!(read_bounded(stdout, CLI_LIMIT), read_bounded(stderr, 64000))?;
            if !child.wait().await.map_err(|_| "kubectl stopped unexpectedly.")?.success() {
                let message = String::from_utf8_lossy(&err).to_lowercase();
                return Err(if message.contains("forbidden") {
                    "Kubernetes denied access. Check your context and namespace permissions."
                } else if message.contains("unauthorized") || message.contains("credentials") {
                    "Sign in to this Kubernetes context using your usual CLI, then try again."
                } else if message.contains("alreadyexists") {
                    "That Kubernetes resource already exists. Refresh before trying again."
                } else {
                    "kubectl failed. Check cluster access, the namespace and your current credentials."
                }.into());
            }
            Ok(output)
        }).await.map_err(|_| "kubectl timed out. Refresh the workload status before retrying.")?
    }
}

impl Cluster {
    async fn command(&self, args: &[&str], input: Option<&Value>) -> Result<Vec<u8>, String> {
        let context = format!("--context={}", self.context);
        let ns = if self.namespace.is_empty() {
            "--all-namespaces".to_owned()
        } else {
            format!("--namespace={}", self.namespace)
        };
        let mut scoped = vec![args[0], context.as_str(), ns.as_str()];
        scoped.extend_from_slice(&args[1..]);
        self.cli.run(&scoped, input).await
    }

    async fn get(&self, kind: &str, name: &str) -> Result<Option<Value>, String> {
        if self.namespace.is_empty() || !deployment_name(name) {
            return Err(INVALID.into());
        }
        let data = self
            .command(
                &["get", kind, name, "--ignore-not-found", "-o", "json"],
                None,
            )
            .await?;
        if data.is_empty() {
            return Ok(None);
        }
        serde_json::from_slice(&data)
            .map(Some)
            .map_err(|_| INVALID.into())
    }

    async fn list(&self) -> Result<Vec<OrbitWorkload>, String> {
        let bytes = self
            .command(
                &["get", "deployments.apps", "-l", SELECTOR, "-o", "json"],
                None,
            )
            .await?;
        let result: Value =
            serde_json::from_slice(&bytes).map_err(|_| "Unexpected Kubernetes response.")?;
        let target = target_image();
        let mut workloads: Vec<_> = result["items"]
            .as_array()
            .ok_or("Kubernetes did not return a deployment list.")?
            .iter()
            .filter_map(|d| self.workload(d, target.as_deref()))
            .collect();
        if target.is_some() {
            let resources = if workloads.iter().any(registry::floating) {
                // Never compare :beta against the registry's current tag. A
                // deployment may still be running an older pinned image ID.
                self.command(
                    &["get", "replicasets.apps,pods", "-l", SELECTOR, "-o", "json"],
                    None,
                )
                .await
                .ok()
                .and_then(|data| serde_json::from_slice::<Value>(&data).ok())
            } else {
                None
            };
            let items = resources
                .as_ref()
                .and_then(|r| r["items"].as_array())
                .map(Vec::as_slice)
                .unwrap_or_default();
            registry::resolve(&mut workloads, items).await;
        }
        Ok(workloads)
    }

    fn workload(&self, d: &Value, target: Option<&str>) -> Option<OrbitWorkload> {
        let meta = &d["metadata"];
        let labels = &meta["labels"];
        let namespace = meta["namespace"].as_str()?;
        let name = meta["name"].as_str()?;
        let uid = meta["uid"].as_str()?;
        let helm = labels["app.kubernetes.io/managed-by"] == "Helm";
        if d["kind"] != "Deployment"
            || d["apiVersion"] != "apps/v1"
            || !meta["deletionTimestamp"].is_null()
            || !deployment_name(name)
            || uid.is_empty()
            || !label(namespace, 63)
            || (!self.namespace.is_empty() && self.namespace != namespace)
            || labels["app.kubernetes.io/name"] != "solar"
            || labels["app.kubernetes.io/component"] != "orbit"
            || (!helm && labels["app.kubernetes.io/managed-by"] != "Solar")
        {
            return None;
        }
        let containers = d.pointer("/spec/template/spec/containers")?.as_array()?;
        let image = containers.iter().find(|c| c["name"] == "orbit")?["image"].as_str()?;
        if !official_image(image) {
            return None;
        }
        let (upgrade_available, version_differs) = comparison(
            image,
            target,
            option_env!("SOLAR_ANCESTOR_COMMITS").unwrap_or_default(),
        );
        let status = &d["status"];
        let ready = meta["generation"].as_u64().is_some_and(|g| {
            status["observedGeneration"]
                .as_u64()
                .is_some_and(|v| v >= g)
        }) && d["spec"]["replicas"] == 1
            && status["readyReplicas"] == 1
            && status["updatedReplicas"] == 1
            && status["availableReplicas"] == 1;
        Some(OrbitWorkload {
            context: self.context.clone(),
            namespace: namespace.into(),
            name: name.into(),
            image: image.into(),
            uid: uid.into(),
            ready,
            upgrade_available,
            version_differs,
            helm_managed: helm,
            needs_pairing: !helm && meta["annotations"][PENDING] == "true",
        })
    }

    async fn rollout(&self, name: &str, uid: &str, image: &str) -> Result<Value, String> {
        self.command(&["rollout", "status", "deployment", name, "--timeout=120s"], None).await
            .map_err(|_| "Deployment saved. Kubernetes could not confirm rollout. Check the image pull, storage and pod events, then refresh.".to_owned())?;
        let d = self.get("deployment.apps", name).await?.ok_or(INVALID)?;
        let w = self.workload(&d, Some(image)).ok_or(INVALID)?;
        if w.name != name || w.uid != uid || w.image != image || !w.ready {
            return Err(INVALID.into());
        }
        Ok(d)
    }

    async fn patch(&self, d: &Value, operations: Vec<Value>) -> Result<(), String> {
        let meta = &d["metadata"];
        let mut patch = vec![
            json!({"op":"test","path":"/metadata/uid","value":meta["uid"].as_str().ok_or(INVALID)?}),
            json!({"op":"test","path":"/metadata/resourceVersion","value":meta["resourceVersion"].as_str().ok_or(INVALID)?}),
        ];
        patch.extend(operations);
        self.command(
            &[
                "patch",
                "deployment.apps",
                meta["name"].as_str().ok_or(INVALID)?,
                "--type=json",
                "-p",
                &Value::Array(patch).to_string(),
            ],
            None,
        )
        .await?;
        Ok(())
    }

    async fn upgrade(
        &self,
        name: &str,
        uid: &str,
        image: &str,
        target: &str,
    ) -> Result<OrbitWorkload, String> {
        let d = self.get("deployment.apps", name).await?.ok_or(INVALID)?;
        let old = self.workload(&d, Some(target)).ok_or(INVALID)?;
        if old.uid != uid
            || old.name != name
            || old.image != image
            || !old.version_differs
            || d["spec"]["replicas"] != 1
            || d["spec"]["paused"] == true
            || d["spec"]["strategy"]["type"] != "Recreate"
        {
            return Err("Refresh Kubernetes and choose a single, unpaused Solar Orbit with a different image and the Recreate strategy.".into());
        }
        let index = d["spec"]["template"]["spec"]["containers"]
            .as_array()
            .ok_or(INVALID)?
            .iter()
            .position(|c| c["name"] == "orbit")
            .ok_or(INVALID)?;
        let path = format!("/spec/template/spec/containers/{index}/image");
        self.patch(
            &d,
            vec![
                json!({"op":"test","path":path,"value":image}),
                json!({"op":"replace","path":path,"value":target}),
            ],
        )
        .await?;
        self.workload(&self.rollout(name, uid, target).await?, Some(target))
            .ok_or_else(|| INVALID.into())
    }

    async fn deploy(
        &self,
        name: &str,
        target: &str,
        owner: &ConnectedRelay,
        expected_uid: Option<&str>,
    ) -> Result<OrbitWorkload, String> {
        // Reserve the Deployment first. A failed claim/pairing can be retried
        // without adopting an existing volume or replacing another workload.
        let d = match (self.get("deployment.apps", name).await?, expected_uid) {
            (Some(d), Some(uid)) if d["metadata"]["uid"] == uid => d,
            (Some(_), None) => return Err("A Deployment already uses this name. Refresh and finish pairing, or pick another name.".into()),
            (None, None) => {
                let deployment = new_deployment(name, &self.namespace, target, &owner.trust);
                let bytes = self
                    .command(&["create", "-f", "-", "-o", "json"], Some(&deployment))
                    .await?;
                serde_json::from_slice(&bytes).map_err(|_| INVALID)?
            }
            _ => return Err(INVALID.into()),
        };
        let w = self.workload(&d, Some(target)).ok_or(INVALID)?;
        if w.name != name
            || !w.needs_pairing
            || w.image != target
            || d["metadata"]["annotations"][OWNER] != owner.trust.owner.id
        {
            return Err("This name is in use. To finish enrollment, choose its original Relay and the matching Orbit image.".into());
        }
        let labels = &d["metadata"]["labels"];
        let instance = labels["app.kubernetes.io/instance"]
            .as_str()
            .ok_or(INVALID)?;
        let claim = format!("{instance}-data");
        if !label(instance, 50)
            || !instance.starts_with("orbit-")
            || d["spec"]["template"]["spec"]["volumes"][0]["persistentVolumeClaim"]["claimName"]
                != claim
        {
            return Err(INVALID.into());
        }
        match self.get("persistentvolumeclaim", &claim).await? {
            None => {
                let pvc = json!({
                    "apiVersion":"v1","kind":"PersistentVolumeClaim",
                    "metadata":{"name":claim, "namespace":self.namespace, "labels":orbit_labels(instance),
                        "annotations":{"net.solar.orbits/deployment-uid":w.uid}},
                    "spec":{"accessModes":["ReadWriteOnce"],"resources":{"requests":{"storage":"10Gi"}}}
                });
                self.command(&["create", "-f", "-"], Some(&pvc)).await?;
            }
            Some(pvc) => {
                if pvc["metadata"]["annotations"]["net.solar.orbits/deployment-uid"] != w.uid {
                    return Err("That volume belongs to a different workload.".into());
                }
            }
        }
        let ready = self.rollout(name, &w.uid, target).await?;
        if ready["metadata"]["annotations"][PENDING] != "true"
            || ready["metadata"]["annotations"][OWNER] != owner.trust.owner.id
        {
            return Err(INVALID.into());
        }
        self.enroll(name, owner).await?;
        let clear = json!({"op":"remove","path":"/metadata/annotations/net.solar.orbits~1enrollment-pending"});
        self.patch(&ready, vec![clear]).await.map_err(|_| {
            "Orbit paired. Retry enrollment to clear the pending status in Kubernetes.".to_owned()
        })?;
        Ok(OrbitWorkload {
            ready: true,
            needs_pairing: false,
            ..w
        })
    }

    async fn enroll(&self, name: &str, owner: &ConnectedRelay) -> Result<(), String> {
        // The identity is generated on the worker PVC. Only a validated public
        // Orbit key leaves the cluster and only the public trust record enters.
        let deployment = format!("deployment/{name}");
        let init = self
            .command(
                &[
                    "exec",
                    &deployment,
                    "-c",
                    "orbit",
                    "--",
                    "/usr/local/bin/solar-orbit",
                    "init",
                ],
                None,
            )
            .await?;
        let device = orbit_key(&init)?;
        let roster = owner_roster(owner).await?;
        if active_device(&roster, &device.id) != Some(&device) {
            if roster.members.iter().any(|m| m.device.id == device.id) {
                return Err("This Orbit identity was revoked. Create a separate Orbit to enroll a new identity.".into());
            }
            let membership = owner
                .relay
                .identity
                .membership(device.clone(), true, 1, &owner.trust.audience)
                .map_err(|_| "Could not sign the Orbit enrollment.")?;
            timeout(
                Duration::from_secs(15),
                owner.relay.post("/v1/members", &membership),
            )
            .await
            .map_err(|_| "Relay enrollment timed out. Retry enrollment to confirm the result.")?
            .map_err(|_| "The Relay could not enroll this Orbit. Check the owner connection.")?;
            if active_device(&owner_roster(owner).await?, &device.id) != Some(&device) {
                return Err("The Relay did not confirm this Orbit identity.".into());
            }
        }
        let pinned = self
            .command(
                &[
                    "exec",
                    "-i",
                    &deployment,
                    "-c",
                    "orbit",
                    "--",
                    "/usr/local/bin/solar-orbit",
                    "trust",
                    "-",
                ],
                Some(&json!(owner.trust)),
            )
            .await
            .map_err(|_| {
                "Orbit enrolled. Check that the pod can reach the selected Relay and retry pairing."
                    .to_owned()
            })?;
        if orbit_key(&pinned)? != device {
            return Err(
                "Orbit identity changed during pairing. Verify the deployed volume.".into(),
            );
        }
        Ok(())
    }
}

fn orbit_key(bytes: &[u8]) -> Result<PublicDevice, String> {
    let invalid = "The deployment did not return a valid public Orbit identity.";
    let device: PublicDevice = serde_json::from_slice(bytes).map_err(|_| invalid)?;
    if device.role != Role::Orbit {
        return Err(invalid.into());
    }
    device.validate().map_err(|_| invalid)?;
    Ok(device)
}

async fn owner_roster(owner: &ConnectedRelay) -> Result<solar_relay_protocol::Roster, String> {
    if !owner.is_current() || owner.relay.identity.public() != &owner.trust.owner {
        return Err("Refresh your Relay owner connection.".into());
    }
    timeout(
        Duration::from_secs(15),
        owner.relay.roster(&owner.data, &owner.trust),
    )
    .await
    .map_err(|_| "The Relay did not respond. Check its connection.")?
    .map_err(|_| "Could not verify the signed Relay roster.".into())
}

fn orbit_labels(instance: &str) -> Value {
    json!({"app.kubernetes.io/name":"solar","app.kubernetes.io/component":"orbit",
        "app.kubernetes.io/managed-by":"Solar","app.kubernetes.io/instance":instance})
}

fn new_deployment(
    name: &str,
    namespace: &str,
    image: &str,
    trust: &solar_relay_client::Trust,
) -> Value {
    let instance = format!("orbit-{}", uuid::Uuid::new_v4().simple());
    let labels = orbit_labels(&instance);
    json!({
        "apiVersion":"apps/v1","kind":"Deployment",
        "metadata":{"name":name,"namespace":namespace,"labels":labels,"annotations":{(PENDING):"true",(OWNER):trust.owner.id}},
        "spec":{"replicas":1,"strategy":{"type":"Recreate"},
            "selector":{"matchLabels":{"app.kubernetes.io/instance":instance,"app.kubernetes.io/component":"orbit"}},
            "template":{"metadata":{"labels":labels},"spec":{
                "automountServiceAccountToken":false,
                "securityContext":{"runAsNonRoot":true,"runAsUser":10001,"runAsGroup":10001,"fsGroup":10001,
                    "fsGroupChangePolicy":"OnRootMismatch","seccompProfile":{"type":"RuntimeDefault"}},
                "containers":[{"name":"orbit","image":image,"imagePullPolicy":"IfNotPresent",
                    "securityContext":{"readOnlyRootFilesystem":true,"allowPrivilegeEscalation":false,"capabilities":{"drop":["ALL"]}},
                    "env":[{"name":"HOME","value":"/data/state"},{"name":"SOLAR_ORBIT_DATA_DIR","value":"/data/state"},
                        {"name":"SOLAR_ORBIT_RELAY_URL","value":trust.audience},{"name":"SOLAR_ORBIT_NAME","value":name},
                        {"name":"SOLAR_ORBIT_AUTONOMY","value":"workspace"}],
                    "volumeMounts":[{"name":"data","mountPath":"/data"},{"name":"tmp","mountPath":"/tmp"}],
                    "resources":{"requests":{"cpu":"100m","memory":"128Mi"},"limits":{"memory":"2Gi"}}}],
                "volumes":[{"name":"data","persistentVolumeClaim":{"claimName":format!("{instance}-data")}},
                    {"name":"tmp","emptyDir":{}}]
            }}
        }
    })
}

#[cfg(test)]
#[path = "kubernetes_tests.rs"]
mod tests;
