# The project and identities for Apelora

Step 5 of 5. Apelora deploys into a **restricted Incus project**, and reaches Incus with two **client certificates**: a restricted *deploy* identity that can see and change that project and nothing else, and an unrestricted *admin* identity for cluster administration. This page creates the project, makes and trusts the certificates, checks them, and collects the values Apelora needs.

The reasons are in [tenancy isolation](../design/tenancy-isolation.md) (the project) and [ADR 0003](../adr/0003-incus-identities-and-cluster-join.md) (the two identities).

```sh
PROJECT=apelora              # the project; Apelora's APELORA_DEPLOY_PROJECTS names it
UPLINK=uplink                # from the OVN page (incusbr0 on a trial bridge)
SERVICE_RANGE=10.0.30.0/28   # from the OVN page
```

## 1. Create the project

Run these on any member, after [OVN](ovn-networking.md):

```sh
incus project create "$PROJECT" \
  -c restricted=true \
  -c features.images=false \
  -c features.profiles=true \
  -c features.networks=true \
  -c restricted.networks.uplinks="$UPLINK"
incus project set "$PROJECT" restricted.networks.subnets="$UPLINK:$SERVICE_RANGE"
incus project set "$PROJECT" restricted.snapshots=allow
incus project set "$PROJECT" restricted.cluster.target=allow
incus project set "$PROJECT" restricted.backups=allow
incus project set "$PROJECT" images.auto_update_cached=false
incus profile device add default root disk path=/ pool=local --project "$PROJECT"
incus network create "$PROJECT-default" --type=ovn network="$UPLINK" --project "$PROJECT"
incus profile device add default eth0 nic name=eth0 network="$PROJECT-default" --project "$PROJECT"
```

| Setting | Why |
|---|---|
| `restricted=true` | Turns on Incus's restrictions for the project: no privileged or nested containers, no host devices or host paths, no raw options. These defaults are what Apelora wants; [tenancy isolation](../design/tenancy-isolation.md#21-baseline-configuration-of-a-created-project) lists them. |
| `features.images=false` | Images are shared with the `default` project, so each image is downloaded once. |
| `features.profiles=true` | The project has its own `default` profile. |
| `features.networks=true`, `restricted.networks.uplinks` | The deploy identity creates each application's OVN network inside the project, attached to this uplink only. |
| `restricted.networks.subnets` | Load balancers in the project may take service addresses from this range, and from nothing else. Incus checks that the range is in the uplink's `ipv4.routes`. With an IPv6 range too, list both, separated by a comma: `uplink:10.0.30.0/28,uplink:fd42:198:100::/112`. |
| `restricted.snapshots=allow` | Volume snapshots, which a restricted project otherwise refuses. |
| `restricted.cluster.target=allow` | Apelora places replicas on named members and moves instances; refused otherwise. |
| `restricted.backups=allow` | Exports of volume backups: Incus writes an archive of a backup copy, which a restricted project otherwise refuses ([ADR 0028](../adr/0028-volume-exports-leave-the-cluster-encrypted.md)). |
| `images.auto_update_cached=false` | Incus does not look for newer builds of the images it keeps. It would sign in to your registries by itself, also with an [account you have removed](deploying-applications.md#use-an-image-that-needs-a-sign-in). Apelora asks for an image whenever it creates or updates an instance. |
| profile `root` on `local` | New instances get their root disk from the `local` pool. |
| network `apelora-default`, profile `eth0` | Instances that are not part of an application network get one shared OVN network. |

Features can only be changed while the project is empty: set them now.

**Without OVN** (to try deployment first): leave out `features.networks`, `restricted.networks.uplinks`, `restricted.networks.subnets` and the `$PROJECT-default` network, and give the profile's `eth0` a managed bridge of the `default` project instead, for example `network=incusbr0`.

**Check:**

```sh
incus project show "$PROJECT"
incus profile show default --project "$PROJECT"
```

Good: the project's `config` lists the settings above; the profile has `root` on `local` and `eth0` on `apelora-default`.

Apelora can also create a project per environment itself, with the admin identity below, using the same baseline written out key by key.

## 2. Keep replicas apart (placement)

Incus decides which member a new instance goes to. Apelora ships a small placement script that puts replicas of one module on different members: `infra/incus/placement.star`. Install it on any member:

```sh
TAG=v0.1.0-alpha.26        # the Apelora release you will install (see install Apelora)
curl -fsSLo /root/placement.star "https://raw.githubusercontent.com/Apelora/apelora-fabric/$TAG/infra/incus/placement.star"
incus config set "instances.placement.scriptlet=$(cat /root/placement.star)"
incus config get instances.placement.scriptlet | head -3
```

Good: the first lines of the script. Use the `key=value` form shown: with `key value`, a value containing `=` makes Incus read the key as an instance name. `incus config unset instances.placement.scriptlet` goes back to Incus's own placement.

## 3. Make the two client certificates

Each is an ordinary X.509 version 3 client certificate with an ECDSA P-384 key, for client authentication only. Make them on the machine that will run Apelora if it exists already (the keys then never travel), otherwise on your workstation, in a directory only root can read. In production that machine is outside this Incus cluster ([install Apelora, the Apelora host](installing-apelora.md#the-apelora-host)); a cluster member is for evaluation installations only:

```sh
DIR=/root/apelora-incus
install -d -m 0700 "$DIR"
for NAME in deploy admin; do
  openssl ecparam -name secp384r1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt -out "$DIR/$NAME.key"
  openssl req -new -x509 -key "$DIR/$NAME.key" -subj "/CN=apelora-$NAME" -days 90 -out "$DIR/$NAME.crt" \
    -config <(printf '[req]\ndistinguished_name=dn\nx509_extensions=v3\n[dn]\n[v3]\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=clientAuth\n')
done
chmod 0600 "$DIR"/*.key
openssl x509 -in "$DIR/deploy.crt" -noout -text | grep -E 'Version|Public-Key|Client Authentication'
```

Good: `Version: 3 (0x2)`, `Public-Key: (384 bit)` and `TLS Web Client Authentication`. Version 3 matters: without the extensions, some `openssl` versions make version 1 certificates, which TLS libraries, Apelora's included, refuse.

They last 90 days. Replacing them has its own runbook: [rotate Apelora's Incus certificates](../runbooks/certificates.md).

## 4. Trust them

Copy the two **certificates** (not the keys) to a member, and add them to Incus's trust store. If you made them on a member, copy them with `cp` instead of `scp`:

```sh
scp /root/apelora-incus/deploy.crt /root/apelora-incus/admin.crt root@10.0.10.11:/root/    # from where you made them
```

```sh
# on that member
incus config trust add-certificate /root/deploy.crt --name apelora-deploy --restricted --projects "$PROJECT"
incus config trust add-certificate /root/admin.crt --name apelora-admin
rm -f /root/deploy.crt /root/admin.crt
incus config trust list -c ntrp
```

Good, as on the lab (where the deploy identity is called `apelora-test`):

```text
┌─────────────────┬─────────┬────────────┬──────────┐
│      NAME       │  TYPE   │ RESTRICTED │ PROJECTS │
├─────────────────┼─────────┼────────────┼──────────┤
│ apelora-admin   │ client  │ NO         │          │
├─────────────────┼─────────┼────────────┼──────────┤
│ apelora-test    │ client  │ YES        │ apelora  │
└─────────────────┴─────────┴────────────┴──────────┘
```

(The list also shows each member as a `server`.)

- The **deploy** identity is restricted to the project. The control plane and the worker use it.
- The **admin** identity is unrestricted. Only the control plane gets it, for join tokens, evacuation, moves and preparing projects. Never give it to a worker.

## 5. Collect what Apelora needs

1. **The members' addresses:** `https://10.0.10.11:8443`, `https://10.0.10.12:8443` and `https://10.0.10.13:8443`. Note at least two. Apelora talks to one member at a time and moves to the next one when that member stops answering.
2. **The cluster certificate**, which Apelora pins: `/var/lib/incus/cluster.crt` on any member (it is the same on all). Copy it to where you made the client certificates. On a member, `cp /var/lib/incus/cluster.crt /root/apelora-incus/cluster.crt` does the same:

   ```sh
   scp root@10.0.10.11:/var/lib/incus/cluster.crt /root/apelora-incus/cluster.crt
   ```

3. **The name inside that certificate**, which Apelora checks it against. It is the first member's host name at the time the cluster was created, not the address:

   ```sh
   openssl x509 -in /root/apelora-incus/cluster.crt -noout -text | grep -o 'DNS:[^,]*' | head -1
   ```

   For example `DNS:srv1` (on the lab, `DNS:lima-apelora-incus`). The part after `DNS:` is `CERT_NAME` on the next page.

## Check that it works

From the machine that will run Apelora, call Incus as the deploy identity. The `--pinnedpubkey` option accepts only the cluster's own key; `-k` alone would accept any server and is not a check:

```sh
cd /root/apelora-incus
PIN="sha256//$(openssl x509 -in cluster.crt -pubkey -noout | openssl pkey -pubin -outform der | openssl dgst -sha256 -binary | openssl enc -base64)"
curl -sS -k --pinnedpubkey "$PIN" --cert deploy.crt --key deploy.key https://10.0.10.11:8443/1.0/projects
curl -sS -k --pinnedpubkey "$PIN" --cert admin.crt  --key admin.key  https://10.0.10.11:8443/1.0 | grep -o '"auth":"[a-z]*"'
```

Good, as on the lab:

```text
{"type":"sync","status":"Success","status_code":200,"operation":"","error_code":0,"error":"","metadata":["/1.0/projects/apelora"]}
"auth":"trusted"
```

The deploy identity sees **only** its project. If the first command lists more projects, the certificate is not restricted; if it answers `403` or `not authorized`, it is not trusted or not granted the project. A wrong pin fails with `SSL: public key does not match pinned public key`.

You now have everything Apelora needs from Incus. Next: [install Apelora Fabric](installing-apelora.md). Its preflight checks this whole setup from Apelora's side.

## Before you rely on it

- The project settings, the certificates, the trust commands and the checks are the lab's (the lab's project was made by `scripts/test-cluster/up.sh` and `ovn.sh`, and its identities are those of `up.sh`). The check commands were run against the lab as written.
- On the lab the certificates were made on the workstation. On a fresh two-server trial, every step of this page was run as written with the certificates made on the Apelora host, which was also a member, and the checks gave the answers shown.
