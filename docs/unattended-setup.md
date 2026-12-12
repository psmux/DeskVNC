# Unattended access in DeskVNC Support: setup, handover and permissions

How DeskVNC Support is set up for unattended access, how this computer's ID
passes between the copy at the sign in screen and the app in the tray, what
each permission does on each platform, what cannot be done and why, and the
checklist for the parts that need a person at the computer.

## One permissions screen

Settings, Unattended access, lists every permission with a checkbox, a
plain description and Select all:

| Permission | Windows | macOS | Linux |
| --- | --- | --- | --- |
| Control the mouse and keyboard | yes | yes, needs Accessibility | yes |
| Lock screen, sign in screen, permission prompts | yes, through the service's SYSTEM copy | sign in window only, see below | display manager's sign in screen only |
| Windows that run as administrator | yes | not applicable | not applicable |
| Helper tools run commands and copy files | yes, as the signed in person | yes | yes |
| Clipboard | yes, never at the sign in screen | yes | yes |
| Sound | yes, muted until the helper unmutes | yes, macOS 13 and later | not yet |
| Commands as the system account at the sign in screen and while locked | yes, admin only | not offered | not offered |
| Start before anyone signs in | service | LaunchAgent in the login window | systemd service |
| Firewall | Windows Firewall rules | application firewall | ufw or firewalld port |

The same list, without the last two rows, is kept for each paired helper and
for the unattended password. A connection gets what the helper's own entry
(or the password's list) allows and what this computer allows, never more.
The logic is in `crates/boundary-session/src/permissions.rs` and
`authorize` in `crates/boundary-session/src/unattended.rs`.

### The password

* New: what the password allows is a list, everything ticked but helper tools
  until the person chooses. Select all includes tools.
* A helper who connects with the password is paired with exactly that list
  (never the system account) and comes back without the password.
* Computers set up before this keep the old rule, viewing and control, and do
  not pair anyone, until the person opens the list. A one time notice offers
  it. While such a password session is live, the sharing screen offers to
  pair that helper.

### Commands as the system account

At the sign in screen and while the screen is locked, nobody is signed in to
run a command as, so a command runs as the system account (Windows). That
is a permission:

* off by default and never part of Select all;
* asked about a second time, then confirmed by an administrator (UAC);
* kept in `system-commands.json` beside the installed copy under Program
  Files, which only an administrator can change. The person's own settings
  file is not enough: any program running as the person could change it, and
  the copy that runs as the system account would then run that program's
  commands. Pairing after the password never passes it on;
* every command run that way is written to `system-commands.log` beside the
  machine ID and shown on the sharing screen.

Without it, a helper's tools are told at the sign in screen that commands
wait for somebody to sign in.

## One elevated step

Confirming runs the app once as administrator (`--setup`, Windows) with the
whole plan, hex encoded so no quoting can change it. That run installs or
updates the service, adds the firewall rules and writes the administrator's
choices. One UAC prompt. Afterwards nothing asks again, a restart included.
When the app has been updated and the installed copy differs, the screen
says so and asks once more.

### Staying elevated across restarts (Windows)

When helpers may control windows that run as administrator, the app in the
tray has to run elevated itself, or Windows drops its input into those
windows. A Run key entry can never start elevated. Two ways can, with no
prompt:

1. a scheduled task with RunLevel Highest and a logon trigger;
2. the SYSTEM service starting the app with the person's linked full token.

This uses the second. The service already hears every sign in the moment it
happens (session change notifications) and starts the app at once, so the
same start is elevated when it should be, with no second mechanism to keep
in step, no task for the person to find and wonder about, and no Task
Scheduler conditions (on battery, idle, network) that can hold a task back.
The service asks Windows for the person's token (`WTSQueryUserToken`), takes
the linked full token (`TokenLinkedToken`) when the person is an
administrator working with a filtered one, and starts the app with it. A
person who is not an administrator has no such token and the app starts as
usual. The permissions screen shows the rights the app runs with now.

## No gap at sign in

Before, the copy at the sign in screen stepped aside the moment somebody
signed in, and the app in the tray, started by the Run key with
`--background`, appeared up to two minutes later. Nothing answered as the ID
in between. Now (`crates/boundary-app/src/handover.rs`):

* the service starts the app in the tray the moment somebody signs in;
* the copy at the sign in screen keeps answering as the same ID after the
  sign in or unlock, and a helper it serves keeps the same connection until
  they leave. The sharing screen shows that helper with an End button;
* it steps aside only when nobody is connected to it and the app in the tray
  has said it is waiting (a note it writes every second), so the ID changes
  hands while nobody uses it. If the app never comes, it steps aside after
  two minutes, as before;
* the service follows session changes as they happen, and the copy waiting
  for the ID after a sign out looks every 250 ms.

Two copies cannot answer as one ID at the same moment (they push each other
off the relay), so the handover takes the time the app needs to reach the
relay. It happens only while nobody is connected.

### What a platform cannot do

* **Windows, sign out.** The app in the tray ends with the person's session,
  and a helper connected to it is disconnected; their viewer connects again
  by itself once the copy at the sign in screen answers. A live connection
  cannot move between two processes.
* **macOS, login and logout.** launchd unloads a LoginWindow agent when
  somebody logs in, so the root copy cannot go on serving after the login,
  and the person's app starts as a login item. The same holds the other way
  at logout. The gap is how long macOS takes to start the login item, which
  is not the two minute delay Windows has.
* **macOS, password prompts.** SecurityAgent's authorization dialogs are
  drawn on the screen and are captured like any window. macOS turns on
  Secure Event Input in password fields, which drops keystrokes posted by
  any program, Boundary included, so a helper sees the prompt but cannot type
  the password into it. Apple's own Screen Sharing gets past this as a system
  component; a third party app cannot. Not tested in this branch.
* **Linux, display manager login.** The display manager tears down the sign
  in screen's display when somebody logs in, so the copy serving it cannot
  continue into the person's session. The person's app starts from their
  desktop's autostart.
* **Linux, firewall.** ufw and firewalld go by port, not by program, so the
  elevated step opens Boundary's direct port (5940, UDP and TCP) in whichever
  is on, and nothing when neither is.

## Firewall rules

* Windows: inbound allow rules for TCP and UDP, each limited to one program:
  the copy under Program Files and the person's copy under
  `%LOCALAPPDATA%\Programs\DeskVNC Support`. All profiles: every connection
  is checked by Boundary itself (encrypted to this computer's key, and only a
  paired helper, the password or the person clicking Allow gets in), so the
  rules only decide whether a helper's packets reach the app directly or go
  round through the relay. Leaving out the public profile would slow helpers
  on exactly the networks they are most often on, and Windows would still
  ask there. Removed again when the service is taken away.
* macOS: `socketfilterfw --add` and `--unblockapp` for the copy in
  Applications and the root copy, in the same administrator step.
* Linux: see above.

## Starting up without a network

The listener answers on the local network at once rather than waiting up to
12 seconds for the relay. While the relay does not answer it is nudged
(`Endpoint::network_change`) every 3 seconds for the first minute, then less
often, and the person is told when it answers. A listener that stops is
started again within 3 seconds during the first three minutes of the app's
life, then with the usual backoff to a minute.

## Measuring

`tools/bench/unattended-signin.ps1` reads the logs beside the machine ID
after a sign in and prints when the person reached their desktop, when the
service started the app, when the copy at the sign in screen stepped aside,
when the app was listening, and how long nobody answered as the ID. With
`-Prompts`, run elevated with process creation auditing on, it counts UAC
prompts since boot.

## Checklist that needs a person

These were not run by the change itself: each needs elevation that a remote
shell must not raise, or a person at the computer. On a Windows test machine
with a fresh account:

1. Unzip DeskVNC Support, start it, Settings, tick Allow unattended access.
   Count the prompts: expect one UAC prompt, and no Windows Security Alert
   (firewall) prompt at any point after.
2. Tick Select all, click Set up everything that is missing. Expect no
   prompt if nothing changed, one if something did.
3. Restart. At the sign in screen, connect a paired helper: it gets in.
4. Sign in while the helper is connected. Expect the helper's picture to
   carry on with no reconnect, and a banner in the app saying they are
   connected since before you signed in, with End their session.
5. Run `tools/bench/unattended-signin.ps1`. Record the gap; expect it to be
   the relay registration time, a few seconds at most, and the app started
   within a few seconds of the sign in, not two minutes.
6. Lock and unlock with a helper connected: no reconnect.
7. Tick Control every window, including ones that run as administrator, confirm, restart, sign
   in: the permissions screen says Running as administrator, and no UAC
   prompt appeared. Untick it, restart: Running without administrator rights.
8. Set the password; the list shows everything but tools ticked. Connect a
   new helper with the password: it is paired and listed with that list.
   Disconnect and connect again without the password: it gets in.
9. Tick Run commands at the sign in screen for that helper: a second question,
   then one UAC prompt. Lock the screen, run a command from the helper: it
   runs, and the sharing screen lists it after unlocking.
10. On a computer set up with an older version and a password: the notice
    about the password's list appears once; the password still gives viewing
    and control only until the list is saved.
11. Update the app (a newer exe), open Settings: it says the service runs an
    older copy and asks once to update it.

On macOS: steps 1 to 3 with the login window, the firewall on in System
Settings (no "accept incoming connections" question), and the Screen
Recording and Accessibility rows showing Allowed after granting.
