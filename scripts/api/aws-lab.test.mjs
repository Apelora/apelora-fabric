// SPDX-License-Identifier: AGPL-3.0-only
// Dry runs only. The stand-in accepts the planned lookups and rejects everything else.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { env } from "node:process";
import test from "node:test";

function lab(t) {
  const dir = mkdtempSync(join(tmpdir(), "apelora-aws-plan-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  writeFileSync(join(dir, "aws"), `#!/bin/bash
if [[ $OFFLINE == yes ]]; then touch "$HOME/unexpected-call"; exit 20; fi
region=$4
case $6 in
  get-caller-identity) echo 123456789012 ;;
  describe-availability-zones) echo "\${region}a \${region}b \${region}c" ;;
  describe-images)
    case "$region $*" in
      us-east-1*amd64*) echo "ami-a-x86 /dev/xvda" ;;
      us-east-1*arm64*) echo "ami-a-arm /dev/sda1" ;;
      us-east-2*amd64*) echo "ami-b-x86 /dev/sda1" ;;
      us-east-2*arm64*) echo "ami-b-arm /dev/xvda" ;;
      *) exit 21 ;;
    esac ;;
  describe-instance-type-offerings) echo 1 ;;
  describe-instance-types) echo nested-virtualization ;;
  *) exit 22 ;;
esac
`, { mode: 0o700 });
  return (...args) => {
    const result = spawnSync("bash", ["scripts/test-cluster/aws/up.sh", "--run-id", "lab-test", ...args], {
      encoding: "utf8",
      env: {
        HOME: dir, PATH: dir + ":" + env.PATH, AWS_PROFILE: "fixture", APELORA_TEST_AWS_ACCOUNT: "123456789012",
        OFFLINE: args.includes("--offline") ? "yes" : "no",
      },
    });
    assert.ok(!existsSync(join(dir, "unexpected-call")), "offline run invoked the AWS CLI");
    return result;
  };
}

function launches(result) {
  assert.equal(result.status, 0, result.stderr.slice(-500));
  return result.stderr.replaceAll("\\", "").split("\n").filter((line) => line.includes(" ec2 run-instances "));
}

test("each launch maps the root device of its own regional Debian image", (t) => {
  const plan = launches(lab(t)("--with-arm-metal", "--with-restore-host"));
  assert.equal(plan.length, 10);
  const roots = {
    "ami-a-x86": "/dev/xvda", "ami-a-arm": "/dev/sda1",
    "ami-b-x86": "/dev/sda1", "ami-b-arm": "/dev/xvda",
  };
  assert.deepEqual(new Set(plan.map((line) => line.match(/--image-id (\S+)/)[1])), new Set(Object.keys(roots)));
  for (const line of plan) {
    const image = line.match(/--image-id (\S+)/)[1];
    const disks = JSON.parse(line.match(/--block-device-mappings (\S+)/)[1]);
    assert.equal(disks[0].DeviceName, roots[image], image);
  }
});

test("the offline plan matches the storage and address counts in the cost estimate", (t) => {
  const run = lab(t);
  for (const [options, count, gib] of [
    [[], 8, 590],
    [["--with-arm-metal"], 9, 670],
    [["--with-restore-host"], 9, 620],
    [["--with-arm-metal", "--with-restore-host"], 10, 700],
  ]) {
    const plan = launches(run("--offline", ...options));
    assert.equal(plan.length, count);
    assert.ok(plan.every((line) => line.includes('"AssociatePublicIpAddress":true')));
    const disks = plan.flatMap((line) => JSON.parse(line.match(/--block-device-mappings (\S+)/)[1]));
    assert.equal(disks.reduce((total, disk) => total + disk.Ebs.VolumeSize, 0), gib);
  }
});
