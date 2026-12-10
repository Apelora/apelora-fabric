#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Deletes everything tagged apelora-test=<run id> in both test regions, then checks that nothing
# with the tag is left (docs/development/PRODUCTION-LIKE-TESTS.md, "Tear down").
#
#   down.sh --run-id ID [--offline]   dry run: list what carries the tag, print each delete
#   down.sh --run-id ID --apply       delete, then verify
#
# Requires AWS_PROFILE and APELORA_TEST_AWS_ACCOUNT, like up.sh. It only deletes resources that
# carry the run's tag, and inside a VPC that carries it. Exit status 1 when anything is left.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source-path=SCRIPTDIR source=common.sh
source "$here/common.sh"

usage() { say "usage: $0 --run-id ID [--apply | --offline]"; exit 2; }
while [ $# -gt 0 ]; do
  case $1 in
    --apply) apply=1 ;;
    --offline) offline=1 ;;
    --run-id) [ $# -ge 2 ] || usage; run_id=$2; shift ;;
    *) usage ;;
  esac
  shift
done
[ -n "$run_id" ] || usage
check_run_id
guard
F="Name=tag:$TAG_KEY,Values=$run_id"

if [ -n "$offline" ]; then
  say "dry run, offline: nothing is looked up. For each of $REGION_A and $REGION_B, in this order, down.sh would"
  say "  terminate the instances tagged $TAG_KEY=$run_id and wait until they are gone;"
  say "  release tagged Elastic IPs; delete tagged peering connections, unattached network interfaces and volumes;"
  say "  in each tagged VPC: delete its subnets, route tables, network ACLs and security groups (not the defaults),"
  say "  detach and delete its internet gateways, delete the VPC; delete tagged key pairs;"
  say "  then list anything still tagged, and exit 1 if something is."
  exit 0
fi

# Instance ids, without terminated ones.
instances() {
  ro "$1" ec2 describe-instances --filters "$F" Name=instance-state-name,Values=pending,running,stopping,stopped,shutting-down \
    --query 'Reservations[].Instances[].InstanceId' --output text | lines
}

clean_region() {
  local region=$1 ids id vpc x assoc
  say "$region:"
  ids=$(instances "$region")
  if [ -n "$ids" ]; then
    # shellcheck disable=SC2086 # one argument per id
    rw "" "$region" ec2 terminate-instances --instance-ids $ids >/dev/null
    # shellcheck disable=SC2086
    rw "" "$region" ec2 wait instance-terminated --instance-ids $ids >/dev/null
  fi
  for x in $(ro "$region" ec2 describe-addresses --filters "$F" --query 'Addresses[].[AllocationId,AssociationId]' --output text | tr '\t' ':' | lines); do
    id=${x%%:*}
    assoc=${x#*:}
    if [ "$assoc" != None ] && [ "$assoc" != "$x" ]; then rw "" "$region" ec2 disassociate-address --association-id "$assoc" >/dev/null; fi
    rw "" "$region" ec2 release-address --allocation-id "$id" >/dev/null
  done
  for id in $(ro "$region" ec2 describe-vpc-peering-connections --filters "$F" \
    Name=status-code,Values=initiating-request,pending-acceptance,provisioning,active \
    --query 'VpcPeeringConnections[].VpcPeeringConnectionId' --output text | lines); do
    rw "" "$region" ec2 delete-vpc-peering-connection --vpc-peering-connection-id "$id" >/dev/null
  done
  for id in $(ro "$region" ec2 describe-network-interfaces --filters "$F" Name=status,Values=available \
    --query 'NetworkInterfaces[].NetworkInterfaceId' --output text | lines); do
    rw "" "$region" ec2 delete-network-interface --network-interface-id "$id" >/dev/null
  done
  for id in $(ro "$region" ec2 describe-volumes --filters "$F" Name=status,Values=available \
    --query 'Volumes[].VolumeId' --output text | lines); do
    rw "" "$region" ec2 delete-volume --volume-id "$id" >/dev/null
  done
  for vpc in $(ro "$region" ec2 describe-vpcs --filters "$F" --query 'Vpcs[].VpcId' --output text | lines); do
    for id in $(ro "$region" ec2 describe-subnets --filters "Name=vpc-id,Values=$vpc" --query 'Subnets[].SubnetId' --output text | lines); do
      rw "" "$region" ec2 delete-subnet --subnet-id "$id" >/dev/null
    done
    for id in $(ro "$region" ec2 describe-route-tables --filters "Name=vpc-id,Values=$vpc" \
      --query 'RouteTables[?!(Associations[?Main])].RouteTableId' --output text | lines); do
      rw "" "$region" ec2 delete-route-table --route-table-id "$id" >/dev/null
    done
    for id in $(ro "$region" ec2 describe-network-acls --filters "Name=vpc-id,Values=$vpc" Name=default,Values=false \
      --query 'NetworkAcls[].NetworkAclId' --output text | lines); do
      rw "" "$region" ec2 delete-network-acl --network-acl-id "$id" >/dev/null
    done
    for id in $(ro "$region" ec2 describe-security-groups --filters "Name=vpc-id,Values=$vpc" \
      --query "SecurityGroups[?GroupName!='default'].GroupId" --output text | lines); do
      rw "" "$region" ec2 delete-security-group --group-id "$id" >/dev/null
    done
    for id in $(ro "$region" ec2 describe-internet-gateways --filters "Name=attachment.vpc-id,Values=$vpc" \
      --query 'InternetGateways[].InternetGatewayId' --output text | lines); do
      rw "" "$region" ec2 detach-internet-gateway --internet-gateway-id "$id" --vpc-id "$vpc" >/dev/null
      rw "" "$region" ec2 delete-internet-gateway --internet-gateway-id "$id" >/dev/null
    done
    rw "" "$region" ec2 delete-vpc --vpc-id "$vpc" >/dev/null
  done
  # An internet gateway that never got attached.
  # shellcheck disable=SC2016 # the backticks are a JMESPath literal
  for id in $(ro "$region" ec2 describe-internet-gateways --filters "$F" --query 'InternetGateways[?length(Attachments)==`0`].InternetGatewayId' --output text | lines); do
    rw "" "$region" ec2 delete-internet-gateway --internet-gateway-id "$id" >/dev/null
  done
  for id in $(ro "$region" ec2 describe-key-pairs --filters "$F" --query 'KeyPairs[].KeyPairId' --output text | lines); do
    rw "" "$region" ec2 delete-key-pair --key-pair-id "$id" >/dev/null
  done
}

# What still carries the tag in a region, from the tagging index, without terminated instances
# (the index keeps those, and recently deleted resources, for a while).
left_in() {
  local region=$1 arn
  for arn in $(ro "$region" resourcegroupstaggingapi get-resources --tag-filters "Key=$TAG_KEY,Values=$run_id" \
    --query 'ResourceTagMappingList[].ResourceARN' --output text | lines); do
    if [[ $arn == *:instance/* ]]; then
      [ -n "$(instances "$region" | { grep -x "${arn##*/}" || true; })" ] || continue
    fi
    printf '%s\n' "$arn"
  done
}

for region in "$REGION_A" "$REGION_B"; do
  clean_region "$region"
done

if [ -z "$apply" ]; then
  say "dry run: nothing was changed. To delete: $0 --apply --run-id $run_id"
  exit 0
fi

# The tagging index lags behind deletes; look again for up to ten minutes.
for attempt in $(seq 1 20); do
  left=$(for region in "$REGION_A" "$REGION_B"; do left_in "$region"; done)
  if [ -z "$left" ]; then
    say "nothing tagged $TAG_KEY=$run_id is left"
    exit 0
  fi
  [ "$attempt" -lt 20 ] || break
  sleep 30
done
say "still tagged $TAG_KEY=$run_id (delete these by hand, then run down.sh --apply again):"
printf '%s\n' "$left" >&2
exit 1
