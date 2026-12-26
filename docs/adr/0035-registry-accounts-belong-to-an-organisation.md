# ADR 0035 — An organisation's account at a registry is sealed in Apelora, and Incus keeps it with the image

Status: **accepted** (2026-12-26, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-26

## Context

[ADR 0034](0034-your-own-images-are-looked-up-and-pinned.md) lets a module run an image of your own,
as long as its registry gives it to everybody. Most companies keep their images in a registry that
asks for a user name and a password.

What shapes the design:

- Two programs need the password. The control plane looks an image up, and Incus downloads it.
- Incus takes an account as part of the registry's address, in the request that creates or rebuilds
  an instance. There is no other way.
- Incus keeps that address, password included. Tried on the test cluster on 2026-12-26 with Incus
  7.8:
  - Its database holds the address in clear for as long as it keeps the image: ten days after the
    last use, by default.
  - A download that stands still for a minute is written to its log as a warning, with the address.
  - It asks the registry for a newer build of the image every six hours, with the stored account.
  - Its API leaves the account out. The source of 7.0 and 7.7 has no such rule.
  - An image it has kept is refused to a request without the account.
- [ADR 0033](0033-application-secrets-are-sealed-and-arrive-as-files.md) has a key file, sealed
  values and a worker that opens them. Its control plane never opens one.
- A password sent to another server than its own registry is given away.

## Decision

1. **An account belongs to an organisation,** one for each registry. All applications of the
   organisation use it, and no other application does.
2. **It is sealed like a secret of an application,** with the same key file. The registry's address
   and the user name are sealed together with the password. A row whose address was changed in the
   database does not open, so nobody with access to the database alone can have the password sent
   elsewhere.
3. **The control plane opens an account only to ask its registry about an image:** for a person who
   designs applications in that organisation, and once a day, by itself, for the images that the
   organisation's applications run ([ADR 0034](0034-your-own-images-are-looked-up-and-pinned.md)).
   This is an exception to ADR 0033, decision 5, for
   accounts only. The secrets of applications are still never opened there.
4. **The worker opens it when Incus is asked for the image.** It is added to the address of that one
   request. It is in no job, plan, log line or error of Apelora, and not in the instance's
   specification. What Incus keeps is said where the account is typed, and in the guides.
5. **It goes only to its own registry,** and to the token service that the registry names. A mirror
   never gets it. An account can be set only for a registry in `APELORA_IMAGE_REGISTRIES` that no
   mirror stands in for. Only an answer of the registry itself says where the token service is, not
   one of a host that the registry sends a request on to.
6. **Apelora signs in before it stores an account.** A wrong password is found by the person who
   typed it, not by the next deployment. A registry that asks for no sign-in leaves this open, and
   the answer says so. Setting an account counts as an image lookup in the rate limits, and a refused
   one is in the audit trail: otherwise this would be a way to guess passwords of a registry.
7. **The API never returns the password.** It lists the registry, the user name, and who set the
   account and when.
8. **Managing accounts is a permission of its own,** `registry.manage`, on the organisation. The
   Organization Owner has it.
9. **Incus does not update images by itself** in the projects Apelora creates
   (`images.auto_update_cached=false`). It would go on signing in with an account that was replaced
   or removed. It asks for the newest build whenever an instance is created, so nothing is lost. A
   project made by hand without this setting gets a note in the Console.

## Consequences

- Whoever may design in the organisation learns what every image the account can read is made of, and
  whoever may deploy can run it. The account should be a token that can only read, and only the images
  that these people may use.
- Losing the key file loses the accounts too. They are set again.
- When a password expires at the registry, running modules go on. A lookup, a deployment and a new
  copy of a lost replica fail until the account is replaced, and the error says so.
- Registries whose passwords last only hours are not served well. Somebody would have to replace the
  account each time.
- **The password is readable on the servers,** in Incus's database and sometimes in its log. Whoever
  is root on a server, or reads a copy of either, has it. Root can read the applications' secrets
  there too. A log that is sent elsewhere takes the password along.
- Removing an account in Apelora does not remove it from Incus. The token must be withdrawn at the
  registry.
- Who cannot accept this uses a mirror that signs in at the registry itself. Incus then never gets
  the account.

## Alternatives

- **One account for the whole installation.** Every organisation could read the images of every other.
- **An account for each application.** The same password would be typed and replaced in many places.
- **Give the account to Incus once,** as an image server of its configuration. Incus has no such
  setting for registries, and its project would share it with everybody who deploys there.
- **The worker does the lookup,** so that the control plane never opens anything. A lookup answers a
  person who waits, and the worker is not asked directly anywhere else. It would need a second way
  between the two for this alone.
- **Pass the images through Apelora,** which would sign in and hand Incus an address without an
  account. The worker would become a registry that every server depends on. A mirror does the same
  with software made for it.
- **Delete the image from Incus after each use,** and the account with it. Apelora's identity has no
  rights on images, and copies of the same module would each download it again.
- **Ask for the password at each deployment.** A replica that is lost at night could not be made again.
