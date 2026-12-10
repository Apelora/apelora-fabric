# Rotate Apelora's Incus certificates

Use this page to replace the certificates Apelora uses to reach Incus. Do it before a certificate expires, and at once if a key may have leaked. Apelora keeps its access to Incus throughout: the old certificate is removed only after the new one works.

## Before you start

- A root shell on a cluster member, to change the Incus trust store.
- Access to the host that runs the control plane and the worker, and permission to restart both services.
- `openssl`, `curl` and `jq` on the machine where you make the new key.
- A directory for keys outside any repository, readable only by its owner (mode `0700`).

Apelora uses two client certificates, called identities:

| Identity | Who uses it | What it may do | Settings that point at it |
|---|---|---|---|
| **Deploy identity** | The control plane and the worker | Only the deploy projects (it is restricted) | `APELORA_INCUS_CLIENT_CERT`, `APELORA_INCUS_CLIENT_KEY` |
| **Admin identity** | The control plane only | Cluster administration (it is unrestricted) | `APELORA_INCUS_ADMIN_CLIENT_CERT`, `APELORA_INCUS_ADMIN_CLIENT_KEY` |

## See when they expire

1. **Open the certificates list.** In the Fabric Console, open **Administration → System → Certificates**. Each certificate shows what it is used for, its subject and issuer, the days left and the date it expires. A certificate within 30 days of expiry shows "renew it soon" and comes first. An expired one shows "Expired … renew it". The alerts **A certificate expires soon** (30 days) and **A certificate expires within a week** (7 days) fire for the same certificates.

Certificates made as [the project and identities page](../guides/apelora-project.md#3-make-the-two-client-certificates) shows last 90 days. Rotate them well before then.

## Rotate one certificate

Rotate one identity at a time. Repeat these steps for the other.

1. **Set the variables.** Use the name of the identity's trust entry and the paths your settings point at:

   ```sh
   NAME=apelora-deploy                     # or apelora-admin
   DIR=/etc/apelora/incus                  # where the key and certificate live, mode 0700
   STEM=deploy                             # file names: $DIR/deploy.key and $DIR/deploy.crt
   INCUS_URL=https://10.0.0.11:8443        # the value of APELORA_INCUS_URL
   SERVER_CERT=/etc/apelora/incus/cluster.crt   # the value of APELORA_INCUS_SERVER_CERT
   ```

2. **Make a new key and certificate.** Keep the same name (the certificate's `CN`). The certificate is for client authentication only:

   ```sh
   umask 077
   openssl ecparam -name secp384r1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt -out "$DIR/$STEM.key.new"
   openssl req -new -x509 -key "$DIR/$STEM.key.new" -subj "/CN=$NAME" -days 90 -out "$DIR/$STEM.crt.new" \
     -addext "basicConstraints=critical,CA:FALSE" -addext "keyUsage=critical,digitalSignature" -addext "extendedKeyUsage=clientAuth"
   ```

3. **Note the old certificate's fingerprint.** You need it in step 7:

   ```sh
   OLD_FP=$(openssl x509 -in "$DIR/$STEM.crt" -noout -fingerprint -sha256 | cut -d= -f2 | tr -d ':' | tr 'A-F' 'a-f')
   echo "$OLD_FP"
   ```

4. **Trust the new certificate with the same restrictions as the old one.** Copy `$STEM.crt.new` to a cluster member and run there:

   - for the deploy identity, restricted to its projects (`PROJECTS` is a comma-separated list, for example `apelora`):

     ```sh
     incus config trust add-certificate deploy.crt.new --name apelora-deploy --restricted --projects "$PROJECTS"
     ```

   - for the admin identity, without `--restricted`:

     ```sh
     incus config trust add-certificate admin.crt.new --name apelora-admin
     ```

   To see the old certificate's projects, run `incus config trust show "$OLD_FP"`.

5. **Check the new certificate before you remove anything.** Run this from the control plane's host:

   ```sh
   curl -s --cert "$DIR/$STEM.crt.new" --key "$DIR/$STEM.key.new" --cacert "$SERVER_CERT" "$INCUS_URL/1.0" | jq -r .metadata.auth
   ```

   You should see `trusted`. For the deploy identity, also check each deploy project. You should see `200`:

   ```sh
   curl -s --cert "$DIR/$STEM.crt.new" --key "$DIR/$STEM.key.new" --cacert "$SERVER_CERT" "$INCUS_URL/1.0/projects/apelora" | jq -r .status_code
   ```

   If you do not see `trusted` and `200`, stop here. The old certificate still works. Go back to step 4.

6. **Put the new files in place and restart.** Move the new key and certificate to the paths the settings point at, then restart the control plane and the worker:

   ```sh
   mv "$DIR/$STEM.crt.new" "$DIR/$STEM.crt"
   mv "$DIR/$STEM.key.new" "$DIR/$STEM.key"
   sudo systemctl restart apelora-control-plane apelora-deployment-worker
   ```

7. **Remove the old certificate from the trust store.** On a cluster member:

   > **Warning:** after this command, the old certificate no longer works anywhere.

   ```sh
   incus config trust remove "$OLD_FP"
   ```

8. **Check that Apelora works.** **Servers → Preflight** passes. **Workloads → Instances** lists the instances. The audit log shows normal activity. **Administration → System → Certificates** shows the new expiry date.

## If a key may have leaked

Rotate that identity at once, following the steps above. The leaked certificate stops working the moment it leaves the trust store (step 7). Then follow [a security incident](security-incident.md).

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| Step 5 does not print `trusted` | The new certificate is not in the trust store, or you added it on a different cluster | Repeat step 4 on a member of this cluster. |
| Step 5 prints `trusted` but not `200` for a project | The new deploy certificate was trusted without that project | Remove the new entry, then repeat step 4 with every project in `--projects`. |
| `curl` reports that the certificate does not match the host name | Apelora reaches Incus under another name (`APELORA_INCUS_TLS_SERVER_NAME`) | Use that name in `INCUS_URL`, and add `--resolve "<name>:8443:<address>"` to the `curl` commands. |
| After the restart, Preflight says a project is not visible | The deploy identity lost a project | See [the deploy identity cannot see its project](deploy-identity.md). |

## Before you rely on it

- Both identities have been rotated this way on a test cluster. The old certificates left the trust store, the deploy identity kept its project restriction, and Apelora worked with the new ones.

## Further reading

- [ADR 0003](../adr/0003-incus-identities-and-cluster-join.md): why there are two identities.
- `scripts/test-cluster/rotate-identity.sh`: the same rotation, scripted for the test cluster.
