import { SECRET_NAME, type ConfigValue, type ModuleClass, type Property } from "./schema";

const SECRET_REF = /^[a-z0-9][a-z0-9._/-]{0,63}$/;

/** The value an instance actually uses: its override, else the class default. */
export function effectiveValue(prop: Property, config: Readonly<Record<string, ConfigValue>> | undefined): ConfigValue | undefined {
  const v = config?.[prop.id];
  return v === undefined ? prop.default : v;
}

/** The limits of the control plane (`crates/domain/src/packages.rs`). */
const MAX_PACKAGES = 50;
const PACKAGE = /^[A-Za-z0-9](?:[A-Za-z0-9._+-]{0,98}[A-Za-z0-9._+])?$/;

/** The setting that lists the extra packages a class installs, if it has one. */
export const packagesSetting = (cls: ModuleClass | undefined): string | undefined =>
  cls?.runtime && cls.runtime.kind !== "incus-oci-container" ? cls.runtime.packages : undefined;

/** The limit of the control plane (`crates/domain/src/secrets.rs`). */
const MAX_SECRETS = 16;

/** The setting that lists the secrets a Linux class gets as files, if it has one. */
export const secretsSetting = (cls: ModuleClass | undefined): string | undefined =>
  cls?.runtime?.kind === "incus-system-container" ? cls.runtime.secretNames : undefined;

/** The names a setting lists: separated by spaces, each once. */
export const listedNames = (value: ConfigValue | undefined): string[] =>
  typeof value === "string" ? [...new Set(value.split(/\s+/).filter(Boolean))] : [];

/** The packages a setting names. */
export const packageNames = listedNames;

/** Like `validateProperty`, with what the class does with the setting: a package list has to be one. */
export function settingProblem(cls: ModuleClass, prop: Property, value: ConfigValue | undefined): { message: string; hint: string } | null {
  const problem = validateProperty(prop, value);
  if (problem) return problem;
  if (secretsSetting(cls) === prop.id) {
    const names = listedNames(value);
    // What is there is not repeated: somebody may have typed the secret itself.
    if (names.some((n) => !SECRET_NAME.test(n))) return { message: `${prop.label}: this is not a list of names.`, hint: "Use names such as db-password (lowercase letters, digits, . _ -), separated by spaces. Never enter the secret itself." };
    return names.length > MAX_SECRETS ? { message: `${prop.label}: ${names.length} secrets are too many.`, hint: `List at most ${MAX_SECRETS}.` } : null;
  }
  if (packagesSetting(cls) !== prop.id) return null;
  const names = packageNames(value);
  const bad = names.find((n) => !PACKAGE.test(n));
  if (bad !== undefined) return { message: `${prop.label}: "${bad}" is not a package name.`, hint: "Separate names with spaces, such as: htop curl. A name has letters, digits and . _ + - only." };
  return names.length > MAX_PACKAGES ? { message: `${prop.label}: ${names.length} packages are too many.`, hint: `List at most ${MAX_PACKAGES}.` } : null;
}

/** Returns a human-readable problem with `value` for `prop`, or null when it is acceptable. */
export function validateProperty(prop: Property, value: ConfigValue | undefined): { message: string; hint: string } | null {
  const empty = value === undefined || value === "";
  if (empty) return prop.required ? { message: `${prop.label} is required.`, hint: `Enter a value for ${prop.label}.` } : null;
  switch (prop.type) {
    case "int": {
      if (typeof value !== "number" || !Number.isInteger(value)) return { message: `${prop.label} must be a whole number.`, hint: "Use digits only." };
      if (prop.min !== undefined && value < prop.min) return { message: `${prop.label} must be at least ${prop.min}.`, hint: `Minimum is ${prop.min}.` };
      if (prop.max !== undefined && value > prop.max) return { message: `${prop.label} must be at most ${prop.max}.`, hint: `Maximum is ${prop.max}.` };
      return null;
    }
    case "enum":
      return prop.options && !prop.options.includes(String(value)) ? { message: `${prop.label}: "${String(value)}" is not an allowed option.`, hint: `Choose one of: ${prop.options.join(", ")}.` } : null;
    case "secret":
      return typeof value === "string" && SECRET_REF.test(value) ? null : { message: `${prop.label} must be a secret reference name.`, hint: "Use a short name such as db-password (lowercase letters, digits, . _ / -). Never paste the secret itself." };
    case "bool":
      return typeof value === "boolean" ? null : { message: `${prop.label} must be on or off.`, hint: "Use the checkbox." };
    case "string":
      return typeof value === "string" && value.length <= 256 ? null : { message: `${prop.label} is too long.`, hint: "Use at most 256 characters." };
  }
}
