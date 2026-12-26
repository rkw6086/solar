use super::*;
use solar_relay_client::Trust;
use solar_relay_protocol::Identity;

fn trust() -> Trust {
    Trust {
        owner: Identity::generate(Role::Owner).public().clone(),
        audience: "https://relay.example.test".into(),
    }
}

#[test]
fn build_images_are_bound_to_the_official_release_or_full_beta_commit() {
    let hash = "a".repeat(40);
    assert_eq!(
        image_for_build("beta", &hash, "false"),
        Some(format!("{REPOSITORY}:sha-{hash}"))
    );
    assert_eq!(
        image_for_build("release", &hash, "false"),
        Some(format!("{REPOSITORY}:{}", env!("CARGO_PKG_VERSION")))
    );
    assert!(image_for_build("development", &hash, "false").is_none());
    assert!(image_for_build("beta", "abcd", "false").is_none());
    assert!(image_for_build("beta", &hash, "true").is_none());
}

#[test]
fn suggestions_require_older_semver_or_verified_ancestry() {
    let old = format!("{REPOSITORY}:1.0.9");
    let new = format!("{REPOSITORY}:1.0.11");
    assert_eq!(comparison(&old, Some(&new), ""), (true, true));
    assert_eq!(comparison(&new, Some(&old), ""), (false, false));
    assert_eq!(comparison(&old, None, ""), (false, false));
    let first = "a".repeat(40);
    let second = "b".repeat(40);
    let beta = format!("{REPOSITORY}:sha-{first}");
    let current = format!("{REPOSITORY}:sha-{second}");
    assert_eq!(comparison(&beta, Some(&current), &first), (true, true));
    assert_eq!(comparison(&beta, Some(&current), ""), (false, true));
    assert_eq!(comparison(&beta, Some(&beta), &first), (false, false));
    let pinned = format!("{REPOSITORY}@sha256:{}", "f".repeat(64));
    assert!(official_image(&pinned));
    assert_eq!(comparison(&pinned, Some(&current), ""), (false, true));
    for image in [
        "solar-orbit:latest",
        "ghcr.io/rkw6086/solar-orbit-other:1",
        "ghcr.io/rkw6086/solar-orbit@sha256:bad",
    ] {
        assert!(!official_image(image));
    }
}

#[test]
fn enforce_names_and_reject_non_orbit_or_malformed_enrollment_keys() {
    assert!(label("nova-2", 52));
    for name in [
        "--privileged",
        "/",
        "x\norbit",
        "one.two",
        "",
        "foo ",
        "-foo",
        "foo-",
    ] {
        assert!(!label(name, 52));
    }
    for role in [Role::Owner, Role::Client, Role::Orbit, Role::Agent] {
        let identity = Identity::generate(role);
        let bytes = serde_json::to_vec(identity.public()).unwrap();
        assert_eq!(orbit_key(&bytes).is_ok(), role == Role::Orbit);
        let mut forged = identity.public().clone();
        forged.id = "x".repeat(64);
        assert!(orbit_key(&serde_json::to_vec(&forged).unwrap()).is_err());
    }
}

#[test]
fn deploy_an_unprivileged_private_workspace_without_relay_or_provider_secrets() {
    let image = format!("{REPOSITORY}:1.0.10");
    let relay = trust();
    let manifest = new_deployment("nova", "solar", &image, &relay);
    assert_eq!(manifest["metadata"]["annotations"][OWNER], relay.owner.id);
    assert_eq!(manifest["metadata"]["annotations"][PENDING], "true");
    let pod = &manifest["spec"]["template"]["spec"];
    assert_eq!(pod["automountServiceAccountToken"], false);
    assert_eq!(pod["securityContext"]["runAsNonRoot"], true);
    let container = &pod["containers"][0];
    assert_eq!(container["image"], image);
    assert_eq!(container["securityContext"]["readOnlyRootFilesystem"], true);
    assert_eq!(
        container["securityContext"]["capabilities"]["drop"],
        json!(["ALL"])
    );
    assert_eq!(container["volumeMounts"][0]["mountPath"], "/data");
    assert!(
        container["env"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "SOLAR_ORBIT_RELAY_URL" && e["value"] == relay.audience)
    );
    for key in [
        "hostPath",
        "API_KEY",
        "privateKey",
        "verifyKey",
        "TRUST_FILE",
    ] {
        assert!(!manifest.to_string().contains(key));
    }
    let again = new_deployment("nova", "solar", &image, &relay);
    assert_ne!(
        pod["volumes"][0],
        again["spec"]["template"]["spec"]["volumes"][0]
    );
}

#[cfg(unix)]
mod cli {
    use super::*;
    use solar_relay_client::Relay;
    use solar_relay_protocol::{Membership, Roster};
    use std::{fs, os::unix::fs::PermissionsExt};

    // A fixture binary chosen directly, never via the machine's PATH.
    fn fake(directory: &std::path::Path) -> Cluster {
        let binary = directory.join("fake kubectl");
        fs::write(
            &binary,
            r#"#!/bin/sh
set -eu
test "$KUBECONFIG" = "$FIXTURE/my kubeconfig"
cd "$FIXTURE"
case "$1" in
  config)
    test "$*" = "config get-contexts -o name"
    printf '%s\n' 'staging cluster' 'production'
    exit 0;;
esac
test "$2" = '--context=staging cluster'
test "$3" = '--namespace=solar'
action="$1"
shift 3
case "$action $1" in
  'get deployments.apps') cat list ;;
  'get deployment.apps')
    if test -f updated; then cat after; elif test -f before; then cat before; fi ;;
  'get persistentvolumeclaim') if test -f claim; then cat claim; fi ;;
  'create -f')
    if test "$#" = 4; then
      cat > deploy-request
      cp after before
      cat before
    else cat > claim; fi ;;
  'patch deployment.apps') printf '%s' "$5" > patch; touch updated ;;
  'rollout status') test "$2" = "deployment" && test "$3" = "nova" ;;
  'exec deployment/nova') test "$6" = "init"; cat device ;;
  'exec -i') test "$7" = "trust"; test "$8" = "-"; cat > trust; cat device ;;
  *) echo 'Forbidden: private key or URL must not be logged' >&2; exit 1 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let environment = BTreeMap::from([
            ("FIXTURE".into(), directory.as_os_str().to_owned()),
            (
                "KUBECONFIG".into(),
                directory.join("my kubeconfig").into_os_string(),
            ),
        ]);
        Cluster {
            cli: Kubectl {
                binary,
                environment,
            },
            context: "staging cluster".into(),
            namespace: "solar".into(),
        }
    }

    fn ready(trust: &Trust, tag: &str) -> Value {
        let mut d = new_deployment("nova", "solar", &format!("{REPOSITORY}:{tag}"), trust);
        d["metadata"]["uid"] = json!("uid1");
        d["metadata"]["resourceVersion"] = json!("rv42");
        d["metadata"]["generation"] = json!(2);
        d["status"] = json!({"observedGeneration":2,"readyReplicas":1,"updatedReplicas":1,"availableReplicas":1});
        d
    }

    #[tokio::test]
    async fn fake_kubectl_discovers_contexts_filters_workloads_and_changes_only_the_selected_image()
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cluster = fake(root);
        assert_eq!(
            cluster.cli.contexts().await.unwrap(),
            ["staging cluster", "production"]
        );
        let err = cluster
            .command(&["unexpected", "operation"], None)
            .await
            .unwrap_err();
        assert!(err.contains("denied") && !err.contains("private"));
        let mut d = ready(&trust(), "1.0.9");
        d["metadata"]["labels"]["app.kubernetes.io/managed-by"] = json!("Helm");
        d["spec"]["template"]["spec"]["containers"]
            .as_array_mut()
            .unwrap()
            .insert(
                0,
                json!({"name":"sidecar","image":"example.test/sidecar:other"}),
            );
        let mut foreign = d.clone();
        foreign["spec"]["template"]["spec"]["containers"][1]["image"] =
            json!("untrusted.example/solar-orbit:1.0.9");
        let mut relay = d.clone();
        relay["metadata"]["labels"]["app.kubernetes.io/component"] = json!("relay");
        fs::write(
            root.join("list"),
            json!({"items":[d,foreign,relay]}).to_string(),
        )
        .unwrap();
        fs::write(root.join("before"), d.to_string()).unwrap();
        let found = cluster.list().await.unwrap();
        assert_eq!(found.len(), 1);
        let w = &found[0];
        assert!(w.ready && w.helm_managed && !w.needs_pairing);
        let new = format!("{REPOSITORY}:1.0.10");
        for (id, image) in [("wrong-uid", w.image.as_str()), ("uid1", "changed")] {
            assert!(cluster.upgrade("nova", id, image, &new).await.is_err());
        }
        assert!(!root.join("patch").exists());
        d["spec"]["template"]["spec"]["containers"][1]["image"] = json!(new);
        fs::write(root.join("after"), d.to_string()).unwrap();
        let saved = cluster
            .upgrade("nova", "uid1", &w.image, &new)
            .await
            .unwrap();
        assert_eq!(saved.image, new);
        assert!(!saved.version_differs);
        let patch: Value = serde_json::from_slice(&fs::read(root.join("patch")).unwrap()).unwrap();
        assert_eq!(
            patch,
            json!([
                {"op":"test","path":"/metadata/uid","value":"uid1"},
                {"op":"test","path":"/metadata/resourceVersion","value":"rv42"},
                {"op":"test","path":"/spec/template/spec/containers/1/image","value":w.image},
                {"op":"replace","path":"/spec/template/spec/containers/1/image","value":new}
            ])
        );
    }

    #[tokio::test]
    async fn fake_kubectl_and_loopback_relay_enroll_only_the_workers_public_key() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cluster = fake(root);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let signer = Identity::generate(Role::Owner);
        let trust = Trust {
            owner: signer.public().clone(),
            audience: "https://relay.example.test".into(),
        };
        let relay = Relay::new(
            signer,
            trust.audience.clone(),
            Some(&format!("http://{}", listener.local_addr().unwrap())),
            true,
        )
        .unwrap();
        let connections = RelayConnections::new(root.join("relay"));
        let owner = connections.fixture_connection(relay, trust.clone()).await;
        let worker = Identity::generate(Role::Orbit);
        let key = worker.public().clone();
        let d = ready(&trust, "1.0.10");
        fs::write(root.join("after"), d.to_string()).unwrap();
        fs::write(root.join("device"), json!(key).to_string()).unwrap();
        let fixture = tokio::spawn(async move {
            let mut roster = Roster {
                owner: trust.owner.clone(),
                members: vec![],
            };
            for verb in ["GET /v2/members", "POST /v1/members", "GET /v2/members"] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut data = Vec::new();
                while !data.ends_with(b"\r\n\r\n") {
                    assert!(data.len() < 8192);
                    data.push(stream.read_u8().await.unwrap());
                }
                let headers = String::from_utf8(data).unwrap();
                assert!(headers.starts_with(verb));
                if verb.starts_with("POST") {
                    let length: usize = headers
                        .lines()
                        .filter_map(|l| l.split_once(':'))
                        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                        .unwrap()
                        .1
                        .trim()
                        .parse()
                        .unwrap();
                    let mut body = vec![0; length];
                    stream.read_exact(&mut body).await.unwrap();
                    let grant: Membership = serde_json::from_slice(&body).unwrap();
                    assert_eq!(grant.device, key);
                    assert!(grant.active);
                    roster.members.push(grant);
                    roster.verify(&trust.owner, &trust.audience).unwrap();
                }
                let response = json!(roster).to_string();
                stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",response.len()).as_bytes()).await.unwrap();
            }
        });
        let image = format!("{REPOSITORY}:1.0.10");
        assert!(
            cluster
                .deploy("nova", &image, &owner, Some("gone"))
                .await
                .is_err()
        );
        assert!(!root.join("deploy-request").exists());
        let result = cluster.deploy("nova", &image, &owner, None).await.unwrap();
        fixture.await.unwrap();
        assert!(cluster.deploy("nova", &image, &owner, None).await.is_err());
        assert!(
            cluster
                .deploy("nova", &image, &owner, Some("stale-uid"))
                .await
                .is_err()
        );
        assert!(result.ready && !result.needs_pairing);
        let read = |name: &str| {
            serde_json::from_slice::<Value>(&fs::read(root.join(name)).unwrap()).unwrap()
        };
        assert_eq!(
            read("claim")["spec"]["resources"]["requests"]["storage"],
            "10Gi"
        );
        assert_eq!(read("trust"), json!(owner.trust));
        assert_eq!(read("patch")[2]["op"], "remove");
    }
}
