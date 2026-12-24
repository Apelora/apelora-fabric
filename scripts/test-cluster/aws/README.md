# Stage 2 test environment on AWS

These scripts create and delete the AWS part of the production-like tests: two regions, one VPC each over three Availability Zones, the instances for one Incus cluster per region, a host for Apelora's plane, and a VPC peering connection between the regions. The plan, the tests and the cost estimate are in [production-like tests](../../../docs/development/PRODUCTION-LIKE-TESTS.md).

The scripts install nothing on the instances. Incus and Apelora are installed by following the guides, as the plan describes.

## Before you start

- A separate AWS account used only for these tests, with a budget and alarms in AWS Budgets.
- A named AWS CLI profile for that account, with short-lived credentials. No keys in the repository, in a script or in a shell history.
- The AWS CLI version 2.
- Your workstation's public IPv4 address, and an SSH public key.

## Use

1. **Set the variables.** Use your own values:

   ```sh
   export AWS_PROFILE=apelora-test
   export APELORA_TEST_AWS_ACCOUNT=123456789012
   export APELORA_TEST_ADMIN_CIDR=203.0.113.7/32
   export APELORA_TEST_SSH_PUBLIC_KEY=~/.ssh/id_ed25519.pub
   ```

2. **Run the dry run.** It checks the account, reads the zones, the Debian 13 images and the instance types, and prints every call that would change something:

   ```sh
   scripts/test-cluster/aws/up.sh
   ```

   Add `--offline` to skip every AWS call. Placeholders such as `<vpc-us-east-1>` are printed instead of ids.
3. **Create the environment** with the run id the dry run printed:

   ```sh
   RUN=20261210-1432-ab12
   scripts/test-cluster/aws/up.sh --apply --run-id "$RUN"
   ```

   Add `--with-arm-metal` for the ARM64 virtual-machine member (`c7g.metal`, the most expensive instance), and `--with-restore-host` for the restore test's host. Use the same options for the dry run and creation. Each selected host starts immediately. Stop it when idle and include its disks in the [cost estimate](../../../docs/development/PRODUCTION-LIKE-TESTS.md#cost-of-stage-2) until teardown.
4. **Tear it down.** **Warning:** this deletes everything tagged with the run id in both regions. Run it without `--apply` first to see what it would delete:

   ```sh
   scripts/test-cluster/aws/down.sh --run-id "$RUN"
   scripts/test-cluster/aws/down.sh --apply --run-id "$RUN"
   ```

   You should see `nothing tagged apelora-test=<run id> is left`. Otherwise it lists what is left and exits with status 1.

## What the scripts refuse

| Refusal | Why |
|---|---|
| `AWS_PROFILE is not set` | They never use default credentials |
| `the profile's account is … and APELORA_TEST_AWS_ACCOUNT is …` | They act only on the account designated disposable |
| `--apply and --offline cannot be combined` | Nothing is created without the account check |
| `the account has no budget` | `up.sh --apply` needs a budget with alarms first |
| `run id … already has a VPC` | One run id, one environment |
| `… does not report nested-virtualization` | An x86 member type that cannot run Incus virtual machines |

## Details

- Every resource carries the tags `apelora-test=<run id>` and `Name`. Members also carry `apelora-member=<name>`, which a fence provider for AWS would check (a design note in the plan, not built).
- Every call is made with `--profile "$AWS_PROFILE"`. The dry run prints the calls in a form you can copy.
- `down.sh` deletes, in each region: instances, Elastic IPs, peering connections, unattached network interfaces and volumes, then in each tagged VPC its subnets, route tables, network ACLs and security groups, internet gateways and the VPC itself, then key pairs. It then asks the tagging index for anything still tagged, for up to ten minutes, because the index lags behind deletes.
- Resources you create by hand during the tests (a load balancer, Elastic IPs, a network ACL) must carry the run's tag. `down.sh` deletes the Elastic IPs, network ACLs, network interfaces and volumes. It lists anything else, such as a load balancer, for you to delete.
- The variables for regions and instance types are listed in the plan's Details section.
- The scripts run with the bash that ships with macOS (3.2) and with newer versions.

## Before you rely on it

- Only the offline dry run has been run. Neither script has created or deleted anything in AWS yet.
