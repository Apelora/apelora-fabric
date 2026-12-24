#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Stage 2 of the production-like tests (docs/development/PRODUCTION-LIKE-TESTS.md): two AWS
# regions, one VPC each over three Availability Zones, the instances for one Incus cluster per
# region and a host for Apelora's plane, and a VPC peering connection between the regions.
# It installs nothing on the instances: Incus and Apelora are installed by following the guides.
#
#   up.sh [--offline]                                   dry run: print every call, change nothing
#   up.sh --apply [--run-id ID] [--with-arm-metal] [--with-restore-host]
#
# Requires AWS_PROFILE and APELORA_TEST_AWS_ACCOUNT (the account designated disposable); with
# --apply also APELORA_TEST_ADMIN_CIDR (SSH allowed from) and APELORA_TEST_SSH_PUBLIC_KEY, and a
# budget in the account. --offline skips every AWS call (account check, images, zones, types).
# Every resource is tagged apelora-test=<run id>; down.sh deletes by that tag.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source-path=SCRIPTDIR source=common.sh
source "$here/common.sh"

X86_LARGE=${APELORA_TEST_X86_LARGE:-m8i.large}
X86_XLARGE=${APELORA_TEST_X86_XLARGE:-m8i.xlarge}
PLANE_TYPE=${APELORA_TEST_PLANE_TYPE:-m7i.large}
ARM_LARGE=${APELORA_TEST_ARM_LARGE:-m7g.large}
ARM_XLARGE=${APELORA_TEST_ARM_XLARGE:-m7g.xlarge}
ARM_METAL=${APELORA_TEST_ARM_METAL:-c7g.metal}
ROOT_GIB=30
DATA_GIB=50

usage() { say "usage: $0 [--apply | --offline] [--run-id ID] [--with-arm-metal] [--with-restore-host]"; exit 2; }
arm_metal=
restore_host=
while [ $# -gt 0 ]; do
  case $1 in
    --apply) apply=1 ;;
    --offline) offline=1 ;;
    --run-id) [ $# -ge 2 ] || usage; run_id=$2; shift ;;
    --with-arm-metal) arm_metal=1 ;;
    --with-restore-host) restore_host=1 ;;
    *) usage ;;
  esac
  shift
done
if [ -z "$run_id" ]; then
  run_id="$(date -u +%Y%m%d-%H%M)-$(od -An -N2 -tx1 /dev/urandom | tr -d ' \n')"
fi
check_run_id
guard

# The instances: name, region (A or B), zone (1-3), type, architecture, nested virtualization,
# role (plane, member, restore). Members get a second disk for their Incus pool.
spec="plane A 1 $PLANE_TYPE x86_64 no plane
a-1 A 1 $X86_XLARGE x86_64 yes member
a-2 A 2 $X86_XLARGE x86_64 yes member
a-3 A 3 $X86_XLARGE x86_64 yes member
a-4 A 1 $ARM_XLARGE arm64 no member
b-1 B 1 $X86_LARGE x86_64 yes member
b-2 B 2 $X86_LARGE x86_64 yes member
b-3 B 3 $ARM_LARGE arm64 no member"
if [ -n "$arm_metal" ]; then spec+=$'\n'"a-5 A 2 $ARM_METAL arm64 no member"; fi
if [ -n "$restore_host" ]; then spec+=$'\n'"restore B 1 $ARM_LARGE arm64 no restore"; fi

if [ -n "$apply" ]; then
  [[ ${APELORA_TEST_ADMIN_CIDR:-} =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}/(2[4-9]|3[0-2])$ ]] ||
    die "APELORA_TEST_ADMIN_CIDR must be your workstation's address as a /24 to /32, for example 203.0.113.7/32"
  [ -s "${APELORA_TEST_SSH_PUBLIC_KEY:-}" ] || die "APELORA_TEST_SSH_PUBLIC_KEY must name your SSH public key file"
  if grep -q 'PRIVATE KEY' "$APELORA_TEST_SSH_PUBLIC_KEY"; then die "$APELORA_TEST_SSH_PUBLIC_KEY is a private key; give the .pub file"; fi
  budgets=$(ro us-east-1 budgets describe-budgets --account-id "$APELORA_TEST_AWS_ACCOUNT" --query 'Budgets[].BudgetName' --output text | lines)
  [ -n "$budgets" ] || die "the account has no budget; create one with alarms in AWS Budgets first"
fi
admin_cidr=${APELORA_TEST_ADMIN_CIDR:-<your-address>/32}
ssh_key=${APELORA_TEST_SSH_PUBLIC_KEY:-<your-key>.pub}

region_of() { if [ "$1" = A ]; then echo "$REGION_A"; else echo "$REGION_B"; fi; }
zone_of() { get "zones_$1" | cut -d' ' -f"$2"; } # zone_of <A|B> <1-3>

# --- Read-only lookups (skipped with --offline) --------------------------------------------------
for r in A B; do
  region=$(region_of $r)
  put "zones_$r" "${region}a ${region}b ${region}c"
  put "ami_${r}_x86_64" "<debian-13-amd64-$region>"
  put "ami_${r}_arm64" "<debian-13-arm64-$region>"
  put "root_${r}_x86_64" /dev/xvda
  put "root_${r}_arm64" /dev/xvda
done
if [ -z "$offline" ]; then
  for r in A B; do
    region=$(region_of $r)
    if [ -n "$apply" ]; then
      existing=$(ro "$region" ec2 describe-vpcs --filters "Name=tag:$TAG_KEY,Values=$run_id" --query 'Vpcs[].VpcId' --output text | lines)
      [ -z "$existing" ] || die "run id $run_id already has a VPC in $region ($existing); tear it down or choose another run id"
    fi
    zones=$(ro "$region" ec2 describe-availability-zones --filters Name=state,Values=available Name=zone-type,Values=availability-zone \
      --query 'AvailabilityZones[].ZoneName' --output text | lines | head -3 | tr '\n' ' ')
    [ "$(wc -w <<<"$zones")" -eq 3 ] || die "$region has fewer than three available zones"
    put "zones_$r" "${zones% }"
    for arch in x86_64 arm64; do
      debarch=arm64
      if [ "$arch" = x86_64 ]; then debarch=amd64; fi
      found=$(ro "$region" ec2 describe-images --owners "$DEBIAN_OWNER" \
        --filters "Name=name,Values=debian-13-$debarch-*" Name=state,Values=available "Name=architecture,Values=$arch" \
        --query 'sort_by(Images,&CreationDate)[-1].[ImageId,RootDeviceName]' --output text)
      read -r ami dev <<<"$found"
      [[ ${ami:-} =~ ^ami- ]] || die "no Debian 13 $debarch image from Debian's account in $region"
      put "ami_${r}_$arch" "$ami"
      [[ ${dev:-} =~ ^/dev/[a-zA-Z0-9]+$ ]] || die "no valid root device for $ami in $region"
      put "root_${r}_$arch" "$dev"
    done
    say "$region: zones $(get "zones_$r"); images $(get "ami_${r}_x86_64") (amd64), $(get "ami_${r}_arm64") (arm64)"
  done
  while read -r name r z type arch nested role; do
    region=$(region_of "$r")
    zone=$(zone_of "$r" "$z")
    offered=$(ro "$region" ec2 describe-instance-type-offerings --location-type availability-zone \
      --filters "Name=instance-type,Values=$type" "Name=location,Values=$zone" --query 'length(InstanceTypeOfferings)' --output text)
    [ "$offered" = 1 ] || die "$type is not offered in $zone (for $name)"
    if [ "$nested" = yes ]; then
      features=$(ro "$region" ec2 describe-instance-types --instance-types "$type" \
        --query 'InstanceTypes[0].ProcessorInfo.SupportedFeatures' --output text | lines)
      grep -qx nested-virtualization <<<"$features" || die "$type does not report nested-virtualization in $region (for $name)"
    fi
    : "$arch" "$role"
  done <<<"$spec"
  say "instance types are offered in their zones; the x86 members' types support nested virtualization"
fi

if [ -z "$apply" ]; then
  say "dry run (add --apply to do it). Run id: $run_id. Calls that would change something:"
else
  say "creating, run id $run_id"
fi

# --- One region: VPC, internet gateway, routes, three subnets, security group, key pair ----------
net() { # net <A|B> <cidr> <second octet>
  local r=$1 cidr=$2 octet=$3 region vpc igw rtb sg i zone subnet
  region=$(region_of "$r")
  vpc=$(rw "<vpc-$region>" "$region" ec2 create-vpc --cidr-block "$cidr" \
    --tag-specifications "$(tags vpc "apelora-test-$run_id")" --query Vpc.VpcId --output text)
  rw "" "$region" ec2 modify-vpc-attribute --vpc-id "$vpc" --enable-dns-hostnames '{"Value":true}' >/dev/null
  igw=$(rw "<igw-$region>" "$region" ec2 create-internet-gateway \
    --tag-specifications "$(tags internet-gateway "apelora-test-$run_id")" --query InternetGateway.InternetGatewayId --output text)
  rw "" "$region" ec2 attach-internet-gateway --internet-gateway-id "$igw" --vpc-id "$vpc" >/dev/null
  rtb=$(rw "<rtb-$region>" "$region" ec2 create-route-table --vpc-id "$vpc" \
    --tag-specifications "$(tags route-table "apelora-test-$run_id")" --query RouteTable.RouteTableId --output text)
  rw "" "$region" ec2 create-route --route-table-id "$rtb" --destination-cidr-block 0.0.0.0/0 --gateway-id "$igw" >/dev/null
  for i in 1 2 3; do
    zone=$(zone_of "$r" "$i")
    subnet=$(rw "<subnet-$zone>" "$region" ec2 create-subnet --vpc-id "$vpc" --cidr-block "10.$octet.$i.0/24" --availability-zone "$zone" \
      --tag-specifications "$(tags subnet "apelora-test-$run_id-zone-$i")" --query Subnet.SubnetId --output text)
    rw "" "$region" ec2 associate-route-table --route-table-id "$rtb" --subnet-id "$subnet" >/dev/null
    put "subnet_${r}_$i" "$subnet"
  done
  sg=$(rw "<sg-$region>" "$region" ec2 create-security-group --group-name "apelora-test-$run_id" --vpc-id "$vpc" \
    --description "Apelora production-like test $run_id: members and plane" \
    --tag-specifications "$(tags security-group "apelora-test-$run_id")" --query GroupId --output text)
  # Everything between the region's own instances: Incus 8443, Geneve UDP 6081, OVN 6641/6642, SSH.
  rw "" "$region" ec2 authorize-security-group-ingress --group-id "$sg" \
    --ip-permissions "IpProtocol=-1,UserIdGroupPairs=[{GroupId=$sg,Description=same-run}]" >/dev/null
  rw "" "$region" ec2 authorize-security-group-ingress --group-id "$sg" \
    --ip-permissions "IpProtocol=tcp,FromPort=22,ToPort=22,IpRanges=[{CidrIp=$admin_cidr,Description=admin-ssh}]" >/dev/null
  if [ "$r" = B ]; then
    # The plane in region A reaches region B's Incus API over the peering connection.
    rw "" "$region" ec2 authorize-security-group-ingress --group-id "$sg" \
      --ip-permissions "IpProtocol=tcp,FromPort=8443,ToPort=8443,IpRanges=[{CidrIp=$CIDR_A,Description=plane-in-region-a}]" >/dev/null
  fi
  rw "" "$region" ec2 import-key-pair --key-name "apelora-test-$run_id" --public-key-material "fileb://$ssh_key" \
    --tag-specifications "$(tags key-pair "apelora-test-$run_id")" >/dev/null
  put "vpc_$r" "$vpc"
  put "rtb_$r" "$rtb"
  put "sg_$r" "$sg"
}
net A "$CIDR_A" 60
net B "$CIDR_B" 61

# --- Peering between the regions, with routes on both sides --------------------------------------
pcx=$(rw "<pcx>" "$REGION_A" ec2 create-vpc-peering-connection --vpc-id "$(get vpc_A)" --peer-vpc-id "$(get vpc_B)" \
  --peer-region "$REGION_B" --tag-specifications "$(tags vpc-peering-connection "apelora-test-$run_id")" \
  --query VpcPeeringConnection.VpcPeeringConnectionId --output text)
if [ -n "$apply" ]; then
  # The accepter region sees the request a few seconds later.
  for _ in $(seq 1 30); do
    state=$(ro "$REGION_B" ec2 describe-vpc-peering-connections --vpc-peering-connection-ids "$pcx" \
      --query 'VpcPeeringConnections[0].Status.Code' --output text 2>/dev/null || true)
    if [ "$state" = pending-acceptance ]; then break; fi
    sleep 2
  done
fi
rw "" "$REGION_B" ec2 accept-vpc-peering-connection --vpc-peering-connection-id "$pcx" >/dev/null
rw "" "$REGION_B" ec2 create-tags --resources "$pcx" --tags "Key=$TAG_KEY,Value=$run_id" "Key=Name,Value=apelora-test-$run_id" >/dev/null
rw "" "$REGION_A" ec2 create-route --route-table-id "$(get rtb_A)" --destination-cidr-block "$CIDR_B" --vpc-peering-connection-id "$pcx" >/dev/null
rw "" "$REGION_B" ec2 create-route --route-table-id "$(get rtb_B)" --destination-cidr-block "$CIDR_A" --vpc-peering-connection-id "$pcx" >/dev/null

# --- Instances -----------------------------------------------------------------------------------
put ids_A ""
put ids_B ""
put members_A ""
put members_B ""
while read -r name r z type arch nested role; do
  region=$(region_of "$r")
  root_device=$(get "root_${r}_$arch")
  disks="[{\"DeviceName\":\"$root_device\",\"Ebs\":{\"VolumeSize\":$ROOT_GIB,\"VolumeType\":\"gp3\",\"DeleteOnTermination\":true,\"Encrypted\":true}}"
  if [ "$role" = member ]; then
    disks+=",{\"DeviceName\":\"/dev/sdf\",\"Ebs\":{\"VolumeSize\":$DATA_GIB,\"VolumeType\":\"gp3\",\"DeleteOnTermination\":true,\"Encrypted\":true}}"
  fi
  disks+="]"
  set -- ec2 run-instances --image-id "$(get "ami_${r}_$arch")" --instance-type "$type" --key-name "apelora-test-$run_id" --count 1 \
    --network-interfaces "[{\"DeviceIndex\":0,\"SubnetId\":\"$(get "subnet_${r}_$z")\",\"Groups\":[\"$(get "sg_$r")\"],\"AssociatePublicIpAddress\":true}]" \
    --block-device-mappings "$disks" --metadata-options HttpTokens=required,HttpEndpoint=enabled \
    --tag-specifications "$(tags instance "apelora-test-$run_id-$name")" "$(tags volume "apelora-test-$run_id-$name")" \
    "$(tags network-interface "apelora-test-$run_id-$name")"
  if [ "$nested" = yes ]; then set -- "$@" --cpu-options NestedVirtualization=enabled; fi
  id=$(rw "<i-$name>" "$region" "$@" --query 'Instances[0].InstanceId' --output text)
  put "ids_$r" "$(get "ids_$r") $id"
  if [ "$role" = member ]; then put "members_$r" "$(get "members_$r") $id:$name"; fi
done <<<"$spec"

for r in A B; do
  region=$(region_of $r)
  # shellcheck disable=SC2046 # one argument per instance id
  rw "" "$region" ec2 wait instance-running --instance-ids $(get "ids_$r") >/dev/null
  for pair in $(get "members_$r"); do
    id=${pair%%:*}
    name=${pair#*:}
    # OVN routers and service addresses carry addresses that are not the instance's own.
    rw "" "$region" ec2 modify-instance-attribute --instance-id "$id" --no-source-dest-check >/dev/null
    # The tag a fence provider would check before stopping a member (design note, not built).
    rw "" "$region" ec2 create-tags --resources "$id" --tags "Key=apelora-member,Value=$name" >/dev/null
  done
done

if [ -z "$apply" ]; then
  say "dry run: nothing was changed. Run id: $run_id"
  say "to create: $0 --apply --run-id $run_id${arm_metal:+ --with-arm-metal}${restore_host:+ --with-restore-host}"
  exit 0
fi
# shellcheck disable=SC2016 # the backticks are a JMESPath literal, not a shell expansion
query='Reservations[].Instances[].[Tags[?Key==`Name`]|[0].Value,InstanceId,InstanceType,Placement.AvailabilityZone,PrivateIpAddress,PublicIpAddress]'
for r in A B; do
  ro "$(region_of $r)" ec2 describe-instances --filters "Name=tag:$TAG_KEY,Values=$run_id" Name=instance-state-name,Values=running \
    --query "$query" --output table
done
say "created; log in as admin over SSH. Tear down with: $here/down.sh --apply --run-id $run_id"
