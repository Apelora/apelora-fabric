# ADR 0034 — A module can run an image of your own, looked up in its registry and pinned

Status: **accepted** (2026-12-26, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-26

## Context

People can only deploy the modules of the catalog. The Studio's module designer makes a module with
ports and settings, but nothing runs behind it. The parts below it are there: the model describes an
application container with its command, environment, secrets, volumes and readiness check, and the
control plane and the worker deploy one.

What shapes the design:

- People know an image by a tag, such as `ghcr.io/acme/shop:1.4`. A tag can move. Two servers that
  pull it on different days can run different programs, and a rebuild can change the program without
  a deployment.
- The browser talks only to the Apelora API, so it cannot ask a registry anything.
- An API that contacts an address somebody types can be used to look around in the network of the
  control plane.
- An image says which ports, volumes, user and processors it was made for. Asking people to type
  that again leads to mistakes that show only after the deployment.
- A module's class is kept in the browser that made it, and a copy is embedded in every design that
  uses it. When the two differ, the browser's copy has won so far. For a class that runs something,
  that would deploy another image than the design says.

## Decision

1. **The module designer sets what a module runs:** an image, and if needed a command, environment
   variables, secrets, volumes, and whether it may run as several copies. A module without an image
   stays a drawing.
2. **Apelora looks the image up and pins it.** `GET /api/v1/images/lookup` asks the registry which
   digest a name has now, and returns it with the processors, ports, volumes and user of the image.
   The class stores the digest. The tag is kept only to be shown and to ask for a newer build. A design never holds a tag to
   deploy.
3. **Taking a newer image is a change to the module.** Look it up again and deploy. The plan shows
   the change, and replicas are replaced one at a time as for any other change. The Studio looks the
   tag up when somebody opens the module's properties or the deploy dialog, says when it has a newer
   build, and takes that build in one step. It never takes one by itself.
   For what is deployed, the control plane asks the registries once a day
   (`APELORA_IMAGE_CHECK_HOURS`), with the account of the application's organisation. It asks for
   the digest only, which Docker Hub does not count as a download. The answer is on the application
   and raises the alert `image-newer-build`.
4. **The lookup asks only listed registries:** `APELORA_IMAGE_REGISTRIES`, and the installation's
   image mirrors. The list decides whom the control plane contacts. It does not decide what may be
   deployed, which is what `APELORA_IMAGE_SERVERS` does. An image from a registry that is not listed
   can be used when its digest is typed.
5. **Every answer of a registry is checked.** The digest is computed from what was received. Only
   HTTPS is used, answers have a size limit, and a lookup ends after 20 seconds. Registries hand a
   lookup on to other hosts, for their tokens and files. Such a host is refused when it stands for
   this computer or a link-local address, unless it is listed itself. One caller has two lookups at
   a time and thirty a minute.
6. **A port can say which number the program listens on.** Without one, the number of its protocol is
   used, as before.
7. **A volume can have an owner.** A program that does not run as root could not write to a new, empty
   volume. The owner is set when Incus makes the volume, and never changed afterwards.
8. **A design keeps the classes it was saved with.** When the browser has another definition under the
   same name and version, the design's own one gets a version made from its content. The properties
   of such a module offer the browser's current definition. Editing the design's own one changes
   that design only. Whatever version a design claims, it never replaces or hides a module of the
   browser's catalog.

## Consequences

- An image of your own is code that nobody at Apelora has looked at. It runs in an unprivileged
  container, on the application's network, with only the connections that are drawn. The right to
  deploy an application is the right to run such code in it.
- A security fix in an image arrives only when somebody takes the newer build and deploys. A fix
  under another tag is not noticed.
- The control plane contacts the listed registries by itself, once a day for each image that runs. A
  registry can see from that which images an installation uses.
- A registry that needs a sign-in needs an account
  ([ADR 0035](0035-registry-accounts-belong-to-an-organisation.md)).
- The control plane needs outgoing HTTPS to the listed registries for a lookup. Without it, a digest
  can be typed.

## Alternatives

- **Deploy by tag.** Simple, and different servers would run different programs. A rollback would
  not bring the old program back.
- **Look the tag up at each deployment.** A deployment would change programs that nobody meant to
  change, and the plan would not be the same as what is applied.
- **Any registry in the lookup, with private addresses refused.** Registries inside a company have
  private addresses, and a name can change its address between the check and the request.
- **Let the browser ask the registry.** Registries do not allow it, and it breaks the rule that the
  browser talks only to the Apelora API.
