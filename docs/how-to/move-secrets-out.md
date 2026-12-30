---
title: Move a Secret Out of a Config File
parent: How-To Guides
nav_order: 10
---

# Move a Secret Out of a Config File

`secrets-review.md` tells you which files hold secrets, and on which lines.
This page takes one of them, a password, out of the config file and out of the
image. At the end, the image holds no password, and the service gets it on the
machine each time it starts. From here on you work with the exported files
yourself, without inspectah.

There are two ways. Both use **systemd credentials**: systemd hands a secret to
one service, as a file that other users cannot read.

- **[Way one](#way-one-no-server): no server.** You type the password on each
  machine once, and systemd stores it there, encrypted. This is enough for
  many setups.
- **[Way two](#way-two-a-secret-server): a secret server.** The password lives
  on one server. Each machine fetches the password at boot, or when you restart
  `orders-secret`, the unit that does the fetching. Restarting `orders` alone
  uses the password already fetched. This way builds on way one.

If Ansible or a similar tool already writes secrets to your machines, having it
deliver the credential is fine. If you already have a secret server with its
own client, use that client. The first part of this page, taking the value out,
still applies.

These steps are known to work on RHEL 9 and RHEL 10 in image mode, on machines
on aarch64, without a TPM (a security chip that can hold keys). Not covered
here: machines with a TPM, x86_64, `bootc upgrade` from a registry, and
building on a Mac.

Start from an extracted scan tarball or refine export. Both have the
`Containerfile` and `config/` layout used here. These steps are known to work
with a scan tarball.

## What protects what

| | Who can read it | At rest | Attacker with the image | With git | With a stolen disk |
|---|---|---|---|---|---|
| Way one, no TPM | root, the app's user | Encrypted in `/etc`, key in `/var` | nothing | nothing | **The password.** The key is on the same disk |
| Way one, with a TPM | same | Needs that TPM as well | nothing | nothing | nothing, without that machine |
| Way two | same, plus server admins | Password on the server; encrypted machine login in `/etc`; fetched password under `/run`, which can reach swap | role ID and server name | same | The machine's login, as in the two rows above, until you revoke it |

**Without a TPM, way one does not protect against a stolen disk**, because the
key is on the same disk. Only disk encryption helps.

`systemd-creds has-tpm2` says whether systemd can use a TPM. `yes` means a TPM
can be used for credentials. `partial` means support is incomplete, and the
lines under it say which part is missing. Do not assume the TPM row applies.
RHEL 10 also says the command is now `systemd-analyze has-tpm2`. The TPM row of
the table is how systemd is documented to behave, and these steps do not cover
it.

## The example

The page uses a small service called `orders`. Its config file has the password
in it, shown here as a redacted export has it:

```ini
[orders]
password = REDACTED_PASSWORD_1
```

If you have your own service, put its name, paths and setting in place of
these, and skip the listing.

<details markdown="1">
<summary>The whole example, if you want to follow along</summary>

The config is `/etc/orders/app.conf`, mode `0640`, owner `root:orders`. The
unit is `/etc/systemd/system/orders.service`:

```ini
[Service]
User=orders
ExecStart=/usr/local/bin/orders /etc/orders/app.conf
[Install]
WantedBy=multi-user.target
```

The program is `/usr/local/bin/orders`, mode `0755`. It answers 200 to the right
password and 401 to any other:

```python
#!/usr/bin/python3
import base64, configparser, hmac, sys
from http.server import BaseHTTPRequestHandler, HTTPServer
conf = configparser.ConfigParser(interpolation=None)
conf.read_file(open(sys.argv[1]))
app = conf["orders"]
pw = open(app["password_file"]).read().rstrip("\n") if "password_file" in app else app["password"]
want = "Basic " + base64.b64encode(f"orders:{pw}".encode()).decode()
class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200 if hmac.compare_digest(self.headers.get("Authorization", ""), want) else 401)
        self.end_headers()
HTTPServer(("127.0.0.1", 8085), Handler).serve_forever()
```

Create the account with a fixed id:

```bash
useradd -r -u 815 orders
```

The fixed id matters. With plain `useradd -r`, the account can get an id that
the base image already uses for one of its own accounts. The export then holds
a `FIXME` that is meant to stop the build.

Put a made-up password in the config, enable and start the service, then scan
with `--include-unmanaged`. Without that flag, `/usr/local/bin/orders` is left
behind.

Check a password with this. 200 means it is right, 401 that it is wrong. It
puts the password in your shell history, so use it with made-up ones:

```bash
curl -s -o /dev/null -w '%{http_code}\n' -u orders:THE-PASSWORD 127.0.0.1:8085
```

</details>

## First, take the value out

Both ways need this part.

**Change the password where it is used.** Taking it out of a file does not undo
that it was there: the old value stays in git history, in older images and in
the original export. Treat it as known, and use the new one from here on.

Work in the extracted export, in a `bash` shell. Create a folder for the files
you are about to add: `mkdir -p delivery/orders.service.d`. The
`orders.service.d` folder holds **drop-ins**, files that add settings to a unit
without editing it.

Then give the app the password another way. Choose the first that works for
your app.

### The app can read a password from a file

Replace the `password` line in `config/etc/orders/app.conf`:

```ini
[orders]
password_file = /run/credentials/orders.service/orders-password
```

`/run/credentials/orders.service/` is where systemd puts the credentials of
`orders.service` when it starts. Use your app's own setting for the path.

The file is mode `0400`, owned by the service user, on RHEL 9, and `0440
root:root` with an ACL for the service user on RHEL 10. A program that refuses
group-readable password files may reject it on RHEL 10. If yours does, use a
wrapper.

### It cannot: use a wrapper

A **wrapper** here is a short script that systemd runs before the app. It
writes the full config, password included, to a folder in memory under `/run`.

Delete the `password` line from `config/etc/orders/app.conf` and add
`delivery/orders-render-config`:

```bash
#!/bin/bash
set -euo pipefail
umask 077
password=$(cat "$CREDENTIALS_DIRECTORY/orders-password")
{ cat /etc/orders/app.conf; printf 'password = %s\n' "$password"; } > "$RUNTIME_DIRECTORY/app.conf"
```

The script adds the line at the end of the file, so in a file with sections it
lands in the last one.

`/run/orders` can reach swap. Encrypt swap or have none.

Add `delivery/orders.service.d/40-render.conf`, which runs the script and
points the app at the file it writes:

```ini
[Service]
RuntimeDirectory=orders
RuntimeDirectoryMode=0700
ExecStartPre=/usr/libexec/orders-render-config
ExecStart=
ExecStart=/usr/local/bin/orders /run/orders/app.conf
```

### It only reads environment variables

Use the wrapper, with this as the script's last line:

```bash
printf 'ORDERS_PASSWORD=%s\n' "$password" > "$RUNTIME_DIRECTORY/env"
```

In the drop-in, keep `RuntimeDirectory=orders`, `RuntimeDirectoryMode=0700` and
`ExecStartPre`. Leave out both `ExecStart` lines, so that the original command
stays in effect. Add this under `[Service]`:

```ini
EnvironmentFile=-/run/orders/env
```

The `-` is required. Without it, systemd wants the file before the wrapper has
written it, and the unit fails with `Failed to load environment files: No such
file or directory`.

This works for a password on one line, with no space at either end, no quotes
and no backslashes. Other passwords are not covered here.

This is weaker than a file, because every child process inherits the value.
Never use `Environment=` for a secret: any local user can read it with
`systemctl show`.

### The Containerfile lines

Add these to the `Containerfile`, before `RUN bootc container lint`. Leave out
the second line if you have no wrapper:

```dockerfile
COPY delivery/orders.service.d/ /usr/lib/systemd/system/orders.service.d/
COPY --chmod=0755 delivery/orders-render-config /usr/libexec/
```

Do not build yet. Each way adds one more file first.

## Way one: no server

### Tell the unit where the credential is

Add `delivery/orders.service.d/50-password.conf`:

```ini
[Service]
LoadCredentialEncrypted=orders-password:/etc/credstore.encrypted/orders-password
```

At each start, systemd decrypts that file and gives the result to the service
under the name `orders-password`.

### Check, build and update the machine

Check that the old value is gone from the export. Paste this on its own, and
type the old password at the prompt:

```bash
read -rsp 'old password: ' OLD; printf %s "$OLD" | grep -rlFf - .; unset OLD
```

In a redacted export, it must print no file name. The cursor stays on the
prompt's line. Pressing Enter without typing anything also prints nothing, so
make sure you typed the password before you trust the result.

In a raw export (from a `--no-redaction` scan), expect to see
`./inspection-snapshot.json`. It is the scan's record of the host, and it keeps
the host's version of the file. The build does not copy it or the reports into
the image. Check every other name printed, above all under `config/` and
`unmanaged/`, and take the value out of every file the `Containerfile` copies or
uses in a command.

Keep the original export private and out of git. If this working copy must not
hold the old value at all, take it out of the snapshot and reports too, then
check again. If you will use `inspectah build`, do not delete
`inspection-snapshot.json`: the export must still have it. Replace the value
inside it.

Then build. The command is for a registered RHEL host; see
[Build a bootc Image](build-bootc-image.md#rhel-subscription-cert-handling) for
others:

```bash
podman build -t registry.example.com/orders:v2 .
```

A machine that already runs an earlier image needs one check before you update
it. If someone changed `app.conf` on the machine, for example to type the real
password in, that copy wins over the image's copy:

```bash
sudo ostree admin config-diff | grep orders/app.conf
```

Now [push the image](build-bootc-image.md#push-to-a-registry) and update the
machine the way you normally do, reboot included. If the check printed
`M    orders/app.conf`, run this after the update:

```bash
sudo cp -a /usr/etc/orders/app.conf /etc/orders/app.conf
sudo systemctl restart orders
```

Do not skip the check. With the old file still in place, the app starts
normally with the hand-written password and looks healthy.

### Put the password on each machine

At this point `orders` does not start, and that is expected.
`systemctl status orders` shows `status=243/CREDENTIALS`, and the journal says
`Failed to set up credentials: Protocol error`. **The message does not name the
missing file.** It is the one in `50-password.conf`.

In a root `bash` shell (`sudo -i`), paste this and type the new password at the
prompt. `systemd-creds` encrypts it with a key that stays on this machine:

```bash
install -d -m 0700 /etc/credstore.encrypted
PW=$(systemd-ask-password -n "orders password:") &&
  printf %s "$PW" | systemd-creds encrypt --name=orders-password - /etc/credstore.encrypted/orders-password; unset PW
```

Then, as a separate step:

```bash
systemctl restart orders
```

The password shows as asterisks or dots. `encrypt` also prints `Credential
secret file '/var/lib/systemd/credential.secret' is not located on encrypted
media, using anyway.` That is expected without disk encryption. It is the
stolen-disk limit from the table.

**You are done** when `orders` is running and accepts the new password.

- To change the password later, run both steps again.
- An update keeps the encrypted file and its key. After a `bootc rollback`, run
  both steps again if you changed the password since, because the older `/etc`
  comes back.
- Keep the password somewhere you can get it again. The encrypted file is only
  good on this machine.

If your build itself needs a secret, such as a repository password, see
[Secrets the build needs](#secrets-the-build-needs).

## Way two: a secret server

**OpenBao** is an open source secret server: it keeps secrets and hands them
out to clients that log in. Here each machine has its own login, stored as a
systemd credential as in way one, and fetches the password with `curl` and
`jq`, which the RHEL base images already have.

### Start a practice server

**This server is for practice only. Use made-up passwords and never a real
secret.** Its admin token is printed below, and it keeps everything in memory:
a restart loses it all. A real server needs your own TLS certificates, storage
that lasts, a plan for unlocking it after a restart, an audit log, backups and
no standing root token. Setting one up is not covered here.

Use a machine other than the one that runs `orders`. The easiest is your build
machine, if it runs Linux: run these as your own user, in the extracted export,
so that `delivery/` exists:

```bash
loginctl enable-linger    # rootless podman: without this the server stops, and forgets everything, when you log out
sudo firewall-cmd --add-port=8200/tcp
```

```bash
podman run -d --name bao --hostname bao.example.test -p 8200:8200 \
  -e BAO_DEV_ROOT_TOKEN_ID=practice-only -e BAO_TOKEN=practice-only \
  -e BAO_ADDR=https://127.0.0.1:8200 -e BAO_CACERT=/openbao/file/vault-ca.pem \
  quay.io/openbao/openbao-ubi@sha256:3a1a8cf24cb8bded24e8b8ee3a401b22ad60c3351a305b8c74c1a74989531690 \
  server -dev -dev-tls -dev-tls-cert-dir=/openbao/file -dev-no-store-token
bao() { if [ -t 0 ]; then podman exec bao bao "$@"; else podman exec -i bao bao "$@"; fi; }
until bao status > /dev/null 2>&1; do sleep 1; done
podman cp bao:/openbao/file/vault-ca.pem delivery/bao-ca.pem
```

`bao` is the server's command line tool. The function above lives in this shell
only, so define it again in a new one. The firewall rule lasts until a reboot.
If the container restarts, do everything from here down again, the certificate
and role ID included.

Store a made-up password, and create a **role** that may read only that. The
password is typed in the command, so it stays in your shell history. A role
is a kind of login, and **AppRole** is OpenBao's kind for programs:

```bash
printf %s 'made-up-password' | bao kv put secret/orders password=-
echo 'path "secret/data/orders" { capabilities = ["read"] }' | bao policy write orders -
bao auth enable approle
bao write auth/approle/role/orders token_policies=orders token_ttl=1m token_max_ttl=1m token_num_uses=1
bao read -field=role_id auth/approle/role/orders/role-id     # goes in the unit below
```

The last command prints the **role ID**, which names the role and is not the
secret. It prints with no line break, so your shell prompt follows it directly.

### Add the fetch to the image

Add `delivery/orders-secret.service`, a unit that runs once before `orders`.
Put your role ID in place of `PASTE-THE-ROLE-ID`:

```ini
[Unit]
Description=Fetch the orders password
Wants=network-online.target
After=network-online.target
[Service]
Type=oneshot
RemainAfterExit=yes
LoadCredentialEncrypted=bao-secret-id:/etc/credstore.encrypted/bao-secret-id
Environment=BAO_ADDR=https://bao.example.test:8200
Environment=BAO_ROLE_ID=PASTE-THE-ROLE-ID
RuntimeDirectory=orders-secret
RuntimeDirectoryMode=0700
ExecStart=/usr/libexec/orders-fetch-secret
```

Add the script it runs, `delivery/orders-fetch-secret`. It logs in with the
role ID and the machine's **secret ID** (the secret half of its login), then
reads the password:

```bash
#!/bin/bash
set -euo pipefail
umask 077
api() { curl -sS --fail --max-time 10 --retry 5 --retry-connrefused --cacert /usr/share/orders/bao-ca.pem "$@"; }
token=$(jq -n --arg role_id "$BAO_ROLE_ID" --rawfile secret_id "$CREDENTIALS_DIRECTORY/bao-secret-id" '{$role_id, $secret_id}' |
        api --data @- "$BAO_ADDR/v1/auth/approle/login" | jq -er .auth.client_token)
password=$(printf 'X-Vault-Token: %s\n' "$token" |
           api -H @- "$BAO_ADDR/v1/secret/data/orders" | jq -er .data.data.password)
printf %s "$password" > "$RUNTIME_DIRECTORY/orders-password"
```

Replace the contents of `delivery/orders.service.d/50-password.conf`. Nothing
else about the app changes:

```ini
[Unit]
Requires=orders-secret.service
After=orders-secret.service
[Service]
LoadCredential=orders-password:/run/orders-secret/orders-password
```

These are the `COPY` lines for way two with an app that reads a file:

```dockerfile
COPY delivery/orders.service.d/ /usr/lib/systemd/system/orders.service.d/
COPY delivery/orders-secret.service /usr/lib/systemd/system/
COPY --chmod=0755 delivery/orders-fetch-secret /usr/libexec/
COPY delivery/bao-ca.pem /usr/share/orders/
```

With a wrapper, keep its `COPY` line too. Way two and the wrapper together are
not covered here.

Then [check, build and update](#check-build-and-update-the-machine) as in way
one.

### Give each machine its login

On the server, in the shell where you defined `bao`, make a token for one
machine, with that machine's name in place of `web1`. It works once, within
15 minutes, and the machine trades it for its secret ID:

```bash
bao write -wrap-ttl=15m -field=wrapping_token auth/approle/role/orders/secret-id metadata=host=web1
```

The rest runs on the machine, in a root `bash` shell. The machine must reach
port 8200 on the server by the name `bao.example.test`. If DNS does not have
that name, add it with the server's address:

```bash
echo 'SERVER-ADDRESS bao.example.test' >> /etc/hosts
```

Paste this and give it the token at the prompt:

```bash
install -d -m 0700 /etc/credstore.encrypted
read -rsp 'token: ' WRAP
```

Then paste this:

```bash
SID=$(set -o pipefail; printf 'X-Vault-Token: %s\n' "$WRAP" |
      curl -sS --fail --cacert /usr/share/orders/bao-ca.pem -H @- -X POST \
        https://bao.example.test:8200/v1/sys/wrapping/unwrap | jq -er .data.secret_id) &&
  printf %s "$SID" | systemd-creds encrypt --name=bao-secret-id - /etc/credstore.encrypted/bao-secret-id &&
  systemctl restart orders-secret orders
unset WRAP SID
```

**You are done** when `orders` is running and accepts the password you stored on
the server.

### When something is wrong

Start with `systemctl status orders-secret` and its journal.

| You see | What it means |
|---|---|
| `orders` is `inactive (dead)`, with `Dependency failed` | `orders-secret` failed. Before the machine has its login, it fails with `243/CREDENTIALS` |
| `curl: (22) The requested URL returned error: 400` when you give the token | The token was already used. The login the machine had stays in place. If you did not use the token, someone else may have: revoke that login and investigate |
| The same 400 in the `orders-secret` journal | The login was revoked. RHEL 10 also prints `status=4/NOPERMISSION`: that is the exit code of `jq` under a systemd name, not file permissions or SELinux |
| Boot takes about 90 seconds longer, and `orders` is down | The server did not answer. SSH works meanwhile |
| `orders` shows `Dependency failed` at once, and the `orders-secret` journal has `curl` error 7 | The network refused the connection |

After either of the last two, run `systemctl start orders` when the server is
back. After a boot or a failed fetch, the machine cannot start `orders` until
the server is back. That is the price of a server.

### Change the password

The first line is for a made-up password only: a password typed in a command
stays in shell history. For a real one, use your server tool's way of entering
it without showing or saving it.

Run the first line on the server, and the second in a root shell on each
machine. Restarting `orders-secret` restarts `orders` too:

```bash
printf %s 'the-new-password' | bao kv put secret/orders password=-
systemctl restart orders-secret
```

### Revoke one machine

On the server, list the logins with their machine names:

```bash
for id in $(bao list auth/approle/role/orders/secret-id | tail -n +3); do
  echo "$id $(bao write -field=metadata auth/approle/role/orders/secret-id-accessor/lookup secret_id_accessor=$id)"
done
```

Destroy one, putting its ID in place of `ID`:

```bash
bao write auth/approle/role/orders/secret-id-accessor/destroy secret_id_accessor=ID
```

The app keeps the password it has until `orders-secret` restarts or the machine
reboots, so change the password too. Logins do not expire by default, and
limiting them is not covered here.

The fetched password sits in `/run/orders-secret`, readable by root only. That
folder can reach swap, so encrypt swap or have none.

## Secrets the build needs

Some secrets are needed only while the image builds, such as a repository
password in a `.repo` file. A **build secret** is a file that one `RUN` line
can read and that is not stored in the image.

Take the `.repo` file out of `config/`, keep it somewhere private, and mount it
for the command that needs it. `corp-agent` and `corp.repo` stand for your
package and file:

```dockerfile
RUN --mount=type=secret,id=corp-repo,target=/etc/yum.repos.d/corp.repo dnf install -y corp-agent
```

The generated `Containerfile` already copies your repo files and installs the
packages in one `RUN` with `dnf install`, so add the `--mount` part to that
`RUN`, and to any other that needs the repository, instead of adding a second
install. Then remove other lines that name the file you took out, and the
repo `COPY` line if no repo file is left.

Build with one of these two, not both:

```bash
podman build --secret id=corp-repo,src="$HOME/corp.repo" -t registry.example.com/orders:v2 .
inspectah build edited.tar.gz --tag orders:v2 -- --secret id=corp-repo,src="$HOME/corp.repo"
```

For `inspectah build`, first pack the edited export from the folder above it:
`tar czf edited.tar.gz EXPORT-FOLDER`. Use a full path in `src=`, because a
relative one fails there. Under `sudo`, `$HOME` may be root's.

A build without the `--secret` flag can still succeed from cached layers. Add
`--no-cache` to be sure the build gets what it needs.

## Warnings

**Do not encrypt during a build.** On RHEL 9.9 and 10.3 it fails, with `no
encryption key available`. If it did work, the key would be in the image beside
the secret.

**Credentials the old host already had.** Plain ones live in
`/etc/credstore/`. A normal scan replaces their contents with placeholders and
lists them in `secrets-review.md`; a `--no-redaction` scan keeps and lists
them. Move each one as this page shows, and delete it from the export. Files in
`config/etc/credstore.encrypted/` were encrypted for the old host and do not
open on a new machine: delete them from the export and encrypt again on the new
one.

**SELinux.** RHEL's httpd cannot read a systemd credential: SELinux denies it.
Expect the same from other confined daemons. Have a wrapper copy it to the
daemon's own directory.

<details markdown="1">
<summary>The httpd wrapper that works with SELinux enforcing</summary>

Here the credential is `probe.conf`, a piece of Apache config that you
encrypted with `--name=probe.conf`. This is a drop-in in `httpd.service.d`:

```ini
[Service]
LoadCredentialEncrypted=probe.conf:/etc/credstore.encrypted/probe.conf
ExecStartPre=/usr/libexec/httpd-render-config
```

This is `/usr/libexec/httpd-render-config`, mode `0755`:

```bash
#!/bin/bash
set -euo pipefail
umask 077
cat "$CREDENTIALS_DIRECTORY/probe.conf" > /run/httpd/probe.conf
```

Point your Apache config at `/run/httpd/probe.conf`.

</details>

## Other tools

- [SOPS](https://github.com/getsops/sops) with
  [age](https://github.com/FiloSottile/age) keeps encrypted values in git.
- HashiCorp Vault: if you run it, use it with its own client. This page's
  script is not covered for Vault.
