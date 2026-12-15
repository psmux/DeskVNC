import { useEffect, useRef, useState, type ReactNode } from "react";
import { BoundaryProviderSetup } from "./BoundaryProviderSetup";
import { openExternal, writeClipboard } from "../lib/tauri";
import { copyButtonLabel, copyFailedHint, copyOutcomeMs, type CopyOutcome } from "../lib/copyButton";
import { isMac } from "../lib/util";
import {
  setCodeService,
  shortId,
  support,
  useSupport,
  type NetworkProfile,
  type Permissions,
  type RunAs,
  type SupportView,
} from "../lib/support";

/** Whether this is Windows, where the service and the system account exist. */
const onWindows = (): boolean => !isMac && navigator.userAgent.includes("Windows");

/**
 * Get help: let someone see or control this computer, with nothing else to
 * download. Everything DeskVNC Support offers the person being helped is
 * here: a code or invitation, the approval, control and their tools as
 * separate choices, pairing, and unattended access.
 *
 * The approval itself and the banner shown while someone is connected live in
 * `SupportOverlay`, so they appear whether or not this window is open.
 */
export function GetHelp(): ReactNode {
  const dialog = useRef<HTMLDialogElement>(null);
  const [open, setOpen] = useState(false);
  const view = useSupport();
  const show = () => {
    setOpen(true);
    dialog.current?.showModal();
    void support.refreshDisplays().catch(() => undefined);
  };
  const close = () => {
    setOpen(false);
    dialog.current?.close();
  };
  const helping = (view?.unattended.active.length ?? 0) > 0;
  const busy = view?.sharing || helping;
  return (
    <>
      <button
        type="button"
        className={`rounded-md border px-3 py-1.5 text-sm hover:bg-inset ${busy ? "border-danger text-danger" : "border-subtle text-primary"}`}
        onClick={show}
        title="Let someone you trust see or control this computer"
      >
        {view?.connected || helping ? "Sharing" : "Get help"}
      </button>
      <dialog
        ref={dialog}
        onClose={() => setOpen(false)}
        className="m-auto max-h-[90vh] w-full max-w-2xl overflow-y-auto rounded-lg border border-subtle bg-raised p-6 text-primary shadow-lg backdrop:bg-black/40"
      >
        {open && view ? <Body view={view} onClose={close} /> : null}
      </dialog>
    </>
  );
}

function Body({ view, onClose }: { view: SupportView; onClose: () => void }): ReactNode {
  const [error, setError] = useState("");
  const run = (action: () => Promise<unknown>) => {
    setError("");
    action().catch((err) => setError(String(err)));
  };
  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-start gap-3">
        <div>
          <h2 className="text-lg font-semibold">Get help</h2>
          <p className="mt-1 text-sm text-secondary">
            Let someone you trust see or control this computer. They see nothing until you approve
            them.
          </p>
        </div>
        <button type="button" className="btn-secondary ml-auto shrink-0" onClick={onClose}>
          Close
        </button>
      </div>
      <Notices view={view} run={run} />
      <section className="rounded-lg border border-subtle bg-surface p-4">
        {view.connected ? <Sharing view={view} run={run} /> : <Share view={view} run={run} />}
      </section>
      {error ? <p role="alert" className="text-sm text-danger">{error}</p> : null}
      <StatusLine view={view} />
      <details
        className="rounded-lg border border-subtle p-4"
        open={view.unattended.enabled || view.unattended.passwordNotice}
      >
        <summary className="cursor-pointer font-medium">
          Permissions{" "}
          <span className="text-sm font-normal text-secondary">
            {view.unattended.enabled
              ? `Unattended access on: ${view.unattended.computerSummary}`
              : "Unattended access off"}
          </span>
        </summary>
        <div className="mt-4">
          <PermissionsPanel view={view} run={run} />
        </div>
      </details>
      <details className="rounded-lg border border-subtle p-4">
        <summary className="cursor-pointer font-medium">Settings</summary>
        <div className="mt-4 flex flex-col gap-6">
          <ScreenSettings view={view} run={run} />
          <UnattendedSettings view={view} run={run} />
          <ConnectionSettings view={view} />
          <CodeSettings view={view} />
        </div>
      </details>
    </div>
  );
}

type Run = (action: () => Promise<unknown>) => void;

/**
 * What DeskVNC Support shows above everything: helpers the copy at the sign
 * in screen still serves, the commands they ran as the system account, and
 * the offers to set that copy up, or set it up again.
 */
function Notices({ view, run }: { view: SupportView; run: Run }): ReactNode {
  const u = view.unattended;
  const setup = u.setup;
  const [later, setLater] = useState(false);
  useEffect(() => {
    if (u.enabled) void support.setupStatus().catch(() => undefined);
  }, [u.enabled]);
  const offerLogin =
    setup !== null && setup.loginSupported && u.enabled && !setup.login && !u.loginNoticeDismissed && !u.setupBusy;
  return (
    <>
      {u.signInSessions.map((session) => (
        <div key={session.peer} className="flex flex-wrap items-center gap-3 rounded-lg bg-danger p-3 text-sm text-white">
          <span className="font-semibold">
            {session.name} is connected, since before you signed in or unlocked. Their session goes on as it was
          </span>
          <button
            type="button"
            className="btn-secondary ml-auto"
            onClick={() => run(() => support.endSignInSession(session.peer))}
          >
            End their session
          </button>
        </div>
      ))}
      {u.systemCommands.length > 0 ? (
        <div className="rounded-lg border border-subtle p-3 text-sm">
          <p className="font-semibold">Commands helpers ran as the system account</p>
          {u.systemCommands.map((line, index) => (
            <p key={index} className="mono text-xs">
              {line}
            </p>
          ))}
        </div>
      ) : null}
      {setup?.refresh && !later && !u.setupBusy ? (
        <div className="rounded-lg border border-subtle p-3 text-sm">
          <p className="font-semibold">{setup.refresh.title}</p>
          <p className="text-secondary">{setup.refresh.detail}</p>
          <div className="mt-2 flex gap-2">
            <button type="button" className="btn-primary" onClick={() => run(() => support.setUp())}>
              {setup.refresh.button}
            </button>
            <button type="button" className="btn-secondary" onClick={() => setLater(true)}>
              Not now
            </button>
          </div>
        </div>
      ) : offerLogin ? (
        <div className="rounded-lg border border-subtle p-3 text-sm">
          <p className="font-semibold">Unattended access stops when this computer restarts</p>
          <p className="text-secondary">
            Until somebody signs in, paired helpers cannot reach it. Setting that up asks for an administrator once.
          </p>
          <div className="mt-2 flex gap-2">
            <button type="button" className="btn-primary" onClick={() => run(() => support.setUp())}>
              Set it up
            </button>
            <button type="button" className="btn-secondary" onClick={() => run(() => support.dismissNotice("login"))}>
              Not now
            </button>
          </div>
        </div>
      ) : null}
    </>
  );
}

function Copy({ text, label }: { text: string; label: string }): ReactNode {
  const [outcome, setOutcome] = useState<CopyOutcome>(null);
  const timer = useRef<number | null>(null);
  useEffect(
    () => () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
    },
    [],
  );
  const failed = outcome !== null && !outcome.ok;
  return (
    <button
      type="button"
      className={`btn-secondary px-3 py-1 text-xs ${failed ? "text-danger" : ""}`}
      title={failed ? copyFailedHint(isMac) : undefined}
      onClick={() => {
        void writeClipboard(text).then((ok) => {
          setOutcome({ ok });
          if (timer.current !== null) window.clearTimeout(timer.current);
          timer.current = window.setTimeout(() => setOutcome(null), copyOutcomeMs(ok));
        });
      }}
    >
      {copyButtonLabel(outcome, label)}
    </button>
  );
}

function ScreenPermission(): ReactNode {
  return (
    <div className="flex flex-col gap-2 text-sm">
      <p>Screen Recording permission is needed to share.</p>
      <div>
        <button type="button" className="btn-secondary" onClick={() => void support.requestScreenPermission()}>
          Allow screen recording
        </button>
      </div>
      <p className="text-xs text-secondary">After granting it, quit and reopen DeskVNC if sharing still fails.</p>
    </div>
  );
}

function DisplayPicker({ view, run }: { view: SupportView; run: Run }): ReactNode {
  return (
    <select
      className="field"
      value={view.display ?? ""}
      disabled={view.sharing}
      onChange={(event) => run(() => support.setDisplay(Number(event.target.value)))}
    >
      {view.displays.map((display) => (
        <option key={display.id} value={display.id}>
          {display.name}
        </option>
      ))}
    </select>
  );
}

/** Before anyone is connected: the code, or the button that makes one. */
function Share({ view, run }: { view: SupportView; run: Run }): ReactNode {
  const label = view.codesAvailable ? "Get a code" : "Create invitation";
  let body: ReactNode;
  if (!view.sharing) {
    if (!view.screenPermission) body = <ScreenPermission />;
    else if (view.displays.length === 0) body = <p className="text-sm text-danger">No display found to share.</p>;
    else
      body = (
        <>
          {view.displays.length > 1 ? (
            <label className="text-sm">
              Sharing
              <div className="mt-1">
                <DisplayPicker view={view} run={run} />
              </div>
            </label>
          ) : null}
          <button
            type="button"
            className="btn-primary w-full py-3 text-base"
            disabled={view.networkError !== null}
            onClick={() => run(support.share)}
          >
            {label}
          </button>
          <p className="text-xs text-secondary">One code per session. It expires after 10 minutes if nobody connects.</p>
        </>
      );
  } else if (!view.invitation || view.codeBusy) {
    body = (
      <>
        <p className="text-sm text-secondary">{view.invitation ? "Getting your code…" : "Creating your code…"}</p>
        {view.invitation ? (
          <div>
            <button type="button" className="btn-secondary px-3 py-1 text-xs" onClick={() => run(support.fullInvitation)}>
              Use the full invitation instead
            </button>
          </div>
        ) : null}
      </>
    );
  } else if (view.code) {
    body = (
      <>
        <p className="mono select-all text-center text-3xl font-semibold tracking-wider">{view.code}</p>
        <p className="text-xs text-secondary">Read it out or send it. Your helper enters it, and you approve them here.</p>
        <div className="flex gap-2">
          <Copy text={view.code} label="Copy code" />
          <Copy text={view.invitation} label="Copy the full invitation instead" />
        </div>
      </>
    );
  } else {
    body = (
      <>
        <textarea
          readOnly
          rows={4}
          value={view.invitation}
          className="mono w-full rounded border border-subtle bg-inset p-2 text-xs"
          onFocus={(event) => event.target.select()}
        />
        <div>
          <Copy text={view.invitation} label="Copy invitation" />
        </div>
        <p className="text-xs text-secondary">Send it in any chat and keep it private. It is valid for one session.</p>
        {view.codeMessage ? <p className="text-sm text-danger">{view.codeMessage}</p> : null}
      </>
    );
  }
  return (
    <div className="flex flex-col gap-3">
      <div>
        <h3 className="font-semibold">Allow remote control</h3>
        <p className="text-sm text-secondary">
          Give the person helping you {view.codesAvailable ? "this code" : "this invitation"}. They see nothing until you
          approve them.
        </p>
      </div>
      {body}
      {view.sharing ? (
        <div>
          <button type="button" className="btn-secondary" onClick={() => run(support.stop)}>
            Cancel
          </button>
        </div>
      ) : null}
      <UnattendedSummary view={view} />
    </div>
  );
}

function UnattendedSummary({ view }: { view: SupportView }): ReactNode {
  const u = view.unattended;
  return (
    <div className="mt-2 border-t border-subtle pt-3 text-sm">
      <p>
        Unattended access:{" "}
        {u.enabled ? (
          <span className="text-success">{u.reachable ? "On" : "Starting"}</span>
        ) : (
          <span className="text-secondary">Off. Switch it on under Permissions.</span>

        )}
      </p>
      {u.enabled ? (
        <div className="mt-1 flex items-center gap-2">
          <span className="text-xs text-secondary">This computer's ID</span>
          <span className="mono text-xs">{shortId(u.machineId)}</span>
          <Copy text={u.machineId} label="Copy ID" />
        </div>
      ) : null}
    </div>
  );
}

/** While a helper is connected. */
function Sharing({ view, run }: { view: SupportView; run: Run }): ReactNode {
  const helper = view.helper;
  return (
    <div className="flex flex-col gap-3">
      <div>
        <h3 className="font-semibold">Your screen is being shared</h3>
        <p className="text-sm text-secondary">
          The helper can see the selected display, including notifications and this window.
        </p>
      </div>
      <label className="flex items-center gap-2 text-sm">
        <input
          type="checkbox"
          checked={view.control}
          disabled={!view.inputPermission}
          onChange={(event) => run(() => support.setControl(event.target.checked))}
        />
        Allow the helper to control my mouse and keyboard
      </label>
      {!view.inputPermission ? (
        <div className="text-sm">
          <p className="text-secondary">Control needs Accessibility permission. Viewing works without it.</p>
          <button type="button" className="btn-secondary mt-1" onClick={() => void support.openInputSettings()}>
            Open Accessibility settings
          </button>
        </div>
      ) : null}
      {view.toolsOffered ? (
        <>
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              checked={view.tools}
              onChange={(event) => run(() => support.setTools(event.target.checked))}
            />
            Allow the helper's tools to run commands and copy files
          </label>
          {view.activity.length > 0 ? (
            <div>
              <p className="text-xs text-secondary">What their tools did</p>
              {view.activity.map((line, index) => (
                <p key={index} className="mono truncate text-xs">
                  {line}
                </p>
              ))}
            </div>
          ) : null}
        </>
      ) : null}
      {view.clipboardOffered ? (
        <div>
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              checked={view.clipboard}
              onChange={(event) => run(() => support.setClipboard(event.target.checked))}
            />
            Also let them see what I copy
          </label>
          <p className="text-xs text-secondary">
            Text you copy while they are connected goes to them, and that is sometimes a password. Leave this off unless
            you need it. You can turn it off at any time.
          </p>
        </div>
      ) : null}
      {view.clipboardNote ? (
        <div className="text-sm">
          <p className="text-xs text-secondary">{view.clipboardNote}</p>
          <button
            type="button"
            className="btn-secondary mt-1"
            title="Ends this session and forgets the permission your desktop remembered, so it asks again. Your helper connects again with the new code."
            onClick={() => run(() => support.shareAgain())}
          >
            Share again
          </button>
        </div>
      ) : null}
      <label className="flex items-center gap-2 text-sm">
        <input
          type="checkbox"
          checked={view.soundAllowed}
          onChange={(event) => run(() => support.setSound(event.target.checked))}
        />
        Let the helper hear this computer's sound when they unmute it
      </label>
      {view.soundSending ? <p className="text-xs text-secondary">The helper hears the sound this computer plays.</p> : null}
      {helper ? (
        helper.paired ? (
          <p className="text-sm text-secondary">
            {helper.name} can connect to this computer any time. Remove them under Permissions, Paired helpers, to stop
            it.
          </p>
        ) : (
          <div>
            <button
              type="button"
              className="btn-secondary"
              title="They are remembered by their connection's key. You can remove them later under Settings."
              onClick={() => run(support.pair)}
            >
              Let {helper.name} connect any time, even when I am away
            </button>
          </div>
        )
      ) : null}
      <div>
        <button type="button" className="btn-danger" onClick={() => run(support.stop)}>
          End session
        </button>
      </div>
    </div>
  );
}

function StatusLine({ view }: { view: SupportView }): ReactNode {
  const color = view.error ? "bg-danger" : view.connected || !view.sharing ? "bg-success" : "bg-warning";
  return (
    <div className="flex flex-wrap items-center gap-2 text-xs">
      <span className={`inline-block size-2 rounded-full ${color}`} />
      <span>{view.status}</span>
      {view.warning ? <span className="text-warning">{view.warning}</span> : null}
      {view.route ? <span className="text-secondary">{view.route}</span> : null}
      <span className="ml-auto text-secondary">{view.networkLabel}</span>
    </div>
  );
}

function ScreenSettings({ view, run }: { view: SupportView; run: Run }): ReactNode {
  return (
    <section className="flex flex-col gap-2">
      <h3 className="font-semibold">Screen to share</h3>
      {view.displays.length > 0 ? (
        <div className="flex gap-2">
          <DisplayPicker view={view} run={run} />
          <button type="button" className="btn-secondary shrink-0" onClick={() => run(support.refreshDisplays)}>
            Refresh
          </button>
        </div>
      ) : (
        <p className="text-sm text-danger">No display found.</p>
      )}
      {!view.screenPermission ? <ScreenPermission /> : null}
      {!view.inputPermission ? (
        <div className="text-sm">
          <p className="text-secondary">
            Accessibility permission is needed for a helper to control this computer. Viewing works without it.
          </p>
          <button type="button" className="btn-secondary mt-1" onClick={() => void support.openInputSettings()}>
            Open Accessibility settings
          </button>
        </div>
      ) : null}
    </section>
  );
}

/**
 * The addresses a helper on the same network, or a VPN, can type instead of
 * the ID, and on Windows the one firewall change that lets them in.
 */
function DirectAddresses({ addresses, reachable, run }: { addresses: string[]; reachable: boolean; run: Run }): ReactNode {
  const [allowed, setAllowed] = useState<boolean | null>(null);
  useEffect(() => {
    if (!reachable) return;
    let live = true;
    void support
      .directAllowed()
      .then((answer) => live && setAllowed(answer))
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [reachable]);
  if (addresses.length === 0) return null;
  return (
    <div className="mt-2">
      <p className="text-xs text-secondary">Or by address, on a network that reaches this computer</p>
      <ul className="flex flex-col gap-1">
        {addresses.map((address) => (
          <li key={address} className="flex items-center gap-2">
            <span className="mono text-xs">{address}</span>
            <Copy text={address} label="Copy" />
          </li>
        ))}
      </ul>
      {allowed === false ? (
        <div className="mt-1 flex flex-wrap items-center gap-2">
          <p className="text-xs text-secondary">Windows Firewall turns these away until you allow DeskVNC in.</p>
          <button
            type="button"
            className="btn-secondary"
            onClick={() =>
              run(async () => {
                await support.allowDirect();
                setAllowed(await support.directAllowed());
              })
            }
          >
            Allow connections by address
          </button>
        </div>
      ) : null}
    </div>
  );
}

function UnattendedSettings({ view, run }: { view: SupportView; run: Run }): ReactNode {
  const u = view.unattended;
  return (
    <section className="flex flex-col gap-2 text-sm">
      <h3 className="font-semibold">Unattended access</h3>
      <p className="text-secondary">
        Let people you trust connect to this computer when nobody is here to approve. Off unless you switch it on.
        DeskVNC, or DeskVNC Support, must be running for it to work.
      </p>
      <UnattendedSwitch view={view} run={run} />
      {u.enabled ? (
        <div>
          <p className="text-xs text-secondary">{u.reachable ? "This computer's ID, reachable now" : "This computer's ID"}</p>
          <div className="flex items-center gap-2">
            <span className="mono break-all text-xs">{u.machineId}</span>
            <Copy text={u.machineId} label="Copy ID" />
          </div>
          <p className="mt-1 text-xs text-secondary">
            A helper enters it as the computer ID, with the unattended password unless they were paired here.
          </p>
          <DirectAddresses addresses={u.addresses} reachable={u.reachable} run={run} />
        </div>
      ) : null}
      <label className="flex items-center gap-2">
        <input type="checkbox" checked={u.autostart} onChange={(event) => run(() => support.setAutostart(event.target.checked))} />
        Start DeskVNC when I sign in, so it is ready
      </label>
      <p className="text-xs text-secondary">
        Paired helpers, the unattended password, what each may do and what is set up on this computer are under
        Permissions, above.
      </p>
      {u.message ? <p className={u.error ? "text-danger" : "text-success"}>{u.message}</p> : null}
    </section>
  );
}

function UnattendedSwitch({ view, run }: { view: SupportView; run: Run }): ReactNode {
  return (
    <label className="flex items-center gap-2">
      <input
        type="checkbox"
        checked={view.unattended.enabled}
        onChange={(event) => run(() => support.setUnattended(event.target.checked))}
      />
      Allow unattended access to this computer
    </label>
  );
}

/**
 * Who may connect unattended and what each may do, and what is set up on this
 * computer, in one place: the same lists, rules and setup as DeskVNC Support's
 * Permissions page. Setup that needs the installed service goes through
 * DeskVNC Support itself (`--status-json`, `--set-up`).
 */
function PermissionsPanel({ view, run }: { view: SupportView; run: Run }): ReactNode {
  const u = view.unattended;
  return (
    <div className="flex flex-col gap-6 text-sm">
      {u.supportAnswers ? (
        <div className="rounded-md border border-subtle p-3">
          <p>
            DeskVNC Support is running and answers unattended connections for this computer, so DeskVNC does not.
            What you change here changes it too.
          </p>
          <button type="button" className="btn-secondary mt-2" onClick={() => run(() => support.openSupport())}>
            Open DeskVNC Support
          </button>
        </div>
      ) : null}
      <SyncLine view={view} run={run} />
      <section className="flex flex-col gap-2">
        <h3 className="font-semibold">Unattended access</h3>
        {u.enabled ? (
          <p className="text-secondary">
            On.{" "}
            {u.helpers.length === 0
              ? "No helper is paired yet."
              : u.helpers.length === 1
                ? "One paired helper may connect."
                : `${u.helpers.length} paired helpers may connect.`}{" "}
            {u.hasPassword ? "The unattended password is set." : "No unattended password."}
          </p>
        ) : (
          <p className="text-secondary">
            Off. Nobody connects without you clicking Allow. Switch it on to let the helpers below, or anyone with the
            unattended password, connect when nobody is here, with only what you allow on this page.
          </p>
        )}
        <UnattendedSwitch view={view} run={run} />
        <ServiceChoices view={view} run={run} />
      </section>
      {u.enabled ? <SetupRows view={view} run={run} /> : null}
      <ComputerPermissions view={view} run={run} />
      <HelperPermissions view={view} run={run} />
      <PasswordPermissions view={view} run={run} />
      {u.message ? <p className={u.error ? "text-danger" : "text-success"}>{u.message}</p> : null}
    </div>
  );
}

const RUN_AS: { value: RunAs; label: string; hint: string }[] = [
  { value: "person", label: "The person signed in", hint: "With the rights they normally work with." },
  {
    value: "administrator",
    label: "The person, with full administrator rights",
    hint: "Commands can change anything an administrator can, without a permission prompt. An administrator agrees to this once.",
  },
  {
    value: "system",
    label: "The system account",
    hint: "Full control of this computer. Only helpers allowed to run commands as the system account, below, may run commands at all.",
  },
];

/**
 * The choices that only mean something once the service is installed on
 * Windows, as DeskVNC Support's Unattended access card shows them. Without the
 * service, Set up everything that is missing below offers to install it.
 */
function ServiceChoices({ view, run }: { view: SupportView; run: Run }): ReactNode {
  const u = view.unattended;
  const setup = u.setup;
  if (!onWindows() || !u.enabled || !setup?.login) return null;
  return (
    <div className="mt-2 flex flex-col gap-2">
      <div>
        <label className="flex items-center gap-2">
          <input
            type="checkbox"
            checked={u.keepAnswering}
            onChange={(event) => run(() => support.setServiceChoices(event.target.checked, u.runAs))}
          />
          Keep this computer reachable through the service (recommended)
        </label>
        <p className="ml-6 text-xs text-secondary">
          The service answers helpers before and after anyone signs in, even if this app is closed.
        </p>
      </div>
      <fieldset className="flex flex-col gap-1">
        <legend>Helper commands and files run as</legend>
        {RUN_AS.map((choice) => (
          <div key={choice.value} className="ml-5">
            <label className="flex items-center gap-2">
              <input
                type="radio"
                name="support-run-as"
                checked={u.runAs === choice.value}
                onChange={() => run(() => support.setServiceChoices(u.keepAnswering, choice.value))}
              />
              {choice.label}
            </label>
            <p className="ml-6 text-xs text-secondary">{choice.hint}</p>
          </div>
        ))}
      </fieldset>
      {u.runAs === "administrator" && !setup.toolsElevated ? (
        <div className="flex flex-wrap items-center gap-2">
          <p className="text-xs text-secondary">
            An administrator has not agreed to this yet, so commands run as the person signed in for now.
          </p>
          <button
            type="button"
            className="btn-secondary px-2.5 py-1 text-xs"
            disabled={u.setupBusy}
            onClick={() => run(() => support.setUp())}
          >
            Apply as administrator
          </button>
        </div>
      ) : null}
    </div>
  );
}

/**
 * DeskVNC carries DeskVNC Support and keeps the installed copies at its
 * version. Says so, or what is left, with the way to finish it: Set up for a
 * copy that needs an administrator once, Try again for anything else.
 */
function SyncLine({ view, run }: { view: SupportView; run: Run }): ReactNode {
  const u = view.unattended;
  const sync = u.supportSync;
  if (!sync) return null;
  if (sync.state === "working") {
    return <p className="text-xs text-secondary">{sync.summary}…</p>;
  }
  if (!sync.failed && !sync.needsAdmin) {
    return <p className="text-xs text-secondary">{sync.summary}</p>;
  }
  return (
    <div className="flex flex-col gap-2 rounded-md border border-subtle p-3">
      <p className={sync.failed ? "text-danger" : undefined}>{sync.summary}</p>
      <div className="flex flex-wrap gap-2">
        {sync.needsAdmin ? (
          <button type="button" className="btn-primary" disabled={u.setupBusy} onClick={() => run(() => support.setUp())}>
            Update it
          </button>
        ) : null}
        <button type="button" className="btn-secondary" onClick={() => run(() => support.syncInstalled())}>
          Try again
        </button>
      </div>
    </div>
  );
}

/**
 * Running commands as the system account on one list: whether an
 * administrator's file allows it now, asking before it is allowed, and taking
 * it away, each through DeskVNC Support's one administrator step.
 */
interface SystemLine {
  granted: boolean;
  /** Ask once before allowing it; `selectAll` when Select all asked. */
  ask: (selectAll: boolean) => void;
  off: () => void;
}

/** Select all, then each line with its detail, as Support draws it. */
function PermissionList({
  view,
  value,
  onChange,
  system,
}: {
  view: SupportView;
  value: Permissions;
  onChange: (next: Permissions) => void;
  /** Shown on a helper's or the password's list once the service is installed on Windows. */
  system?: SystemLine;
}): ReactNode {
  const rows = view.unattended.permissionList;
  const all = rows.every((row) => value[row.key]) && (!system || system.granted);
  const systemRow = view.unattended.systemRow;
  return (
    <div className="flex flex-col gap-1">
      <label
        className="flex items-center gap-2 font-medium"
        title={
          system
            ? "Everything below. You are asked once before helpers may run commands as the system account, and Windows asks for an administrator."
            : "Everything below."
        }
      >
        <input
          type="checkbox"
          checked={all}
          onChange={(event) => {
            const on = event.target.checked;
            if (on && system && !system.granted) {
              system.ask(true);
              return;
            }
            const next = { ...value };
            for (const row of rows) next[row.key] = on;
            onChange(next);
            if (!on && system?.granted) system.off();
          }}
        />
        Select all
      </label>
      <div className="ml-5 flex flex-col gap-1">
        {rows.map((row) => (
          <div key={row.key}>
            <label className="flex items-center gap-2">
              <input
                type="checkbox"
                checked={value[row.key]}
                onChange={(event) => onChange({ ...value, [row.key]: event.target.checked })}
              />
              {row.label}
            </label>
            <p className="ml-6 text-xs text-secondary">{row.detail}</p>
          </div>
        ))}
        {system ? (
          <div className="mt-1">
            <label className="flex items-center gap-2">
              <input
                type="checkbox"
                checked={system.granted}
                onChange={(event) => (event.target.checked ? system.ask(false) : system.off())}
              />
              {systemRow.label}
            </label>
            <p className="ml-6 text-xs text-secondary">{systemRow.detail}</p>
          </div>
        ) : null}
      </div>
    </div>
  );
}

/** A list folded behind Edit, with Save and Cancel. */
function EditablePermissions({
  view,
  value,
  save,
  run,
  startOpen = false,
  system,
}: {
  view: SupportView;
  value: Permissions;
  save: (next: Permissions) => Promise<unknown>;
  run: Run;
  /** Open the list at once, as the password notice's Show the list does. */
  startOpen?: boolean;
  /**
   * Who this list is for, to run commands as the system account: "password"
   * or a helper's key, with the name the question uses and whether an
   * administrator allows it now. Left out where it does not apply.
   */
  system?: { who: string; name: string; granted: boolean };
}): ReactNode {
  const [draft, setDraft] = useState<Permissions | null>(startOpen ? value : null);
  /** The one question before the system account: `true` when Select all asked. */
  const [asking, setAsking] = useState<boolean | null>(null);
  if (!draft) {
    return (
      <button type="button" className="btn-secondary self-start px-2.5 py-1 text-xs" onClick={() => setDraft(value)}>
        Edit
      </button>
    );
  }
  const setup = view.unattended.setup;
  const line: SystemLine | undefined =
    system && onWindows() && setup?.login
      ? {
          granted: system.granted,
          ask: (selectAll) => setAsking(selectAll),
          off: () => run(() => support.setUp({ who: system.who, on: false })),
        }
      : undefined;
  const allow = () => {
    if (!system || asking === null) return;
    const selectAll = asking;
    setAsking(null);
    if (selectAll) {
      // Everything else on the list is saved first, then Windows asks once
      // for an administrator to allow the system account.
      const next = { ...draft };
      for (const row of view.unattended.permissionList) next[row.key] = true;
      setDraft(null);
      run(async () => {
        await save(next);
        await support.setUp({ who: system.who, on: true });
      });
    } else {
      run(() => support.setUp({ who: system.who, on: true }));
    }
  };
  return (
    <div className="flex flex-col gap-2 rounded-md border border-subtle p-3">
      <PermissionList view={view} value={draft} onChange={setDraft} system={line} />
      {asking !== null && system ? (
        <div className="flex flex-col gap-2 rounded-md border border-subtle p-3">
          <p className="font-medium">
            {asking
              ? `${system.name} would get everything on the list, including running any command at the sign in screen and while this computer is locked, as the system account.`
              : `${system.name} would be able to run any command at the sign in screen and while this computer is locked, as the system account.`}
          </p>
          <p className="text-xs text-secondary">
            The system account has full control of this computer: it can read every file, change every setting and add
            accounts. Nobody is signed in to see it happen. Every command is written to the helper activity log and
            shown on the sharing screen.
          </p>
          <p className="text-xs text-secondary">
            Allow it only for someone you would hand an administrator password to. Windows asks for an administrator to
            confirm.
          </p>
          <div className="flex gap-2">
            <button type="button" className="btn-primary" disabled={view.unattended.setupBusy} onClick={allow}>
              Allow, and ask Windows
            </button>
            <button type="button" className="btn-secondary" onClick={() => setAsking(null)}>
              Cancel
            </button>
          </div>
        </div>
      ) : null}
      <div className="flex gap-2">
        <button
          type="button"
          className="btn-primary"
          onClick={() => {
            run(() => save(draft));
            setDraft(null);
          }}
        >
          Save
        </button>
        <button type="button" className="btn-secondary" onClick={() => setDraft(null)}>
          Cancel
        </button>
      </div>
    </div>
  );
}

function StateRow({ ok, label }: { ok: boolean; label: string }): ReactNode {
  return (
    <li className="flex items-baseline gap-2">
      <span className={ok ? "text-success" : "text-danger"}>{ok ? "Allowed" : "Missing"}</span>
      <span>{label}</span>
    </li>
  );
}

const SUPPORT_DOWNLOAD = "https://github.com/psmux/DeskVNC/releases/latest";

/** What is set up on this computer, with the one Set up button on top. */
function SetupRows({ view, run }: { view: SupportView; run: Run }): ReactNode {
  const u = view.unattended;
  const setup = u.setup;
  useEffect(() => {
    void support.setupStatus().catch(() => undefined);
  }, [u.supportInstalled]);
  const windows = !isMac && navigator.userAgent.includes("Windows");
  return (
    <section className="flex flex-col gap-2">
      <h3 className="font-semibold">Set up on this computer</h3>
      {setup ? (
        <>
          <div className="flex flex-wrap gap-2">
            <button type="button" className="btn-primary" disabled={u.setupBusy} onClick={() => run(() => support.setUp())}>
              Set up everything that is missing
            </button>
            <button type="button" className="btn-secondary" onClick={() => run(() => support.setupStatus())}>
              Look again
            </button>
          </div>
          <p className="text-xs text-secondary">
            Asks for an administrator once, and only if something needs one. Done by DeskVNC Support {setup.version}.
          </p>
          <ul className="flex flex-col gap-1">
            {setup.loginSupported ? (
              <StateRow
                ok={setup.login}
                label={
                  isMac
                    ? "Start before anyone signs in, at the login window"
                    : "Start before anyone signs in, such as after a restart, and at the lock screen and UAC prompts"
                }
              />
            ) : null}
            <StateRow ok={setup.firewall} label="Allowed through the firewall, so helpers on this network connect directly" />
            <StateRow ok={setup.autostart === "current"} label="DeskVNC Support starts when you sign in, from the installed copy" />
            {setup.autostart === "stale" && setup.autostartProgram ? (
              <li className="ml-6 text-xs text-secondary">
                Signing in starts {setup.autostartProgram}, which is missing or is not the copy installed here. Set up
                fixes it.
              </li>
            ) : null}
            {windows ? (
              <StateRow
                ok={setup.everyWindow === true}
                label="Helpers allowed every window can click and type in all of them: administrator windows, UAC prompts, the lock screen and Windows error messages"
              />
            ) : null}
          </ul>
          <p className="text-xs text-secondary">
            Running commands as the system account:{" "}
            {setup.systemToolsPassword || setup.systemToolsHelpers.length > 0
              ? `allowed for ${[
                  setup.systemToolsHelpers.length > 0 ? `${setup.systemToolsHelpers.length} helper(s)` : null,
                  setup.systemToolsPassword ? "the password" : null,
                ]
                  .filter(Boolean)
                  .join(" and ")}`
              : "allowed for nobody"}

            . Change it on a helper's list or the password's list below, where Select all includes it after one
            question, or in DeskVNC Support. Windows asks for an administrator either way.{" "}
            <button type="button" className="underline" onClick={() => run(() => support.openSupport())}>
              Open DeskVNC Support
            </button>
          </p>
        </>
      ) : u.supportTooOld ? (
        <div className="flex flex-col gap-2">
          <p className="font-medium">Update DeskVNC Support</p>
          <p className="text-secondary">
            The DeskVNC Support installed on this computer is older than this DeskVNC, so its setup cannot be shown or
            changed from here. Get the new DeskVNC Support, open it and click Set up everything that is missing on its
            Permissions page. That updates the service too.
          </p>
          <button type="button" className="btn-secondary self-start" onClick={() => void openExternal(SUPPORT_DOWNLOAD)}>
            Get DeskVNC Support
          </button>
        </div>
      ) : u.supportInstalled ? (
        <p className="text-secondary">Asking DeskVNC Support what is set up…</p>
      ) : (

        <div className="flex flex-col gap-2">
          <p className="text-secondary">
            Starting before anyone signs in, working at the lock screen and UAC prompts, the firewall and running as
            administrator are set up by DeskVNC Support, which installs a small service. It is not installed on this
            computer. Until it is, helpers reach this computer only while DeskVNC runs and you are signed in.
          </p>
          <button type="button" className="btn-secondary self-start" onClick={() => void openExternal(SUPPORT_DOWNLOAD)}>
            Get DeskVNC Support
          </button>
        </div>
      )}
    </section>
  );
}

function ComputerPermissions({ view, run }: { view: SupportView; run: Run }): ReactNode {
  const u = view.unattended;
  return (
    <section className="flex flex-col gap-2">
      <h3 className="font-semibold">What helpers may do on this computer</h3>
      <p>{u.computerSummary}</p>
      <p className="text-xs text-secondary">Each paired helper, and the password, can be given less than this, never more.</p>
      <EditablePermissions
        view={view}
        value={u.computer}
        save={(next) => support.setComputerPermissions(next)}
        run={run}
      />
    </section>
  );
}

function HelperPermissions({ view, run }: { view: SupportView; run: Run }): ReactNode {
  const u = view.unattended;
  const summary = (id: string) => u.helperSummaries.find((s) => s.id === id)?.summary ?? "";
  return (
    <section className="flex flex-col gap-2">
      <h3 className="font-semibold">Paired helpers</h3>
      {u.helpers.length === 0 ? (
        <p className="text-xs text-secondary">
          None yet. During a support session, choose Let them connect any time to pair the helper. A helper who uses the
          unattended password is paired too.
        </p>
      ) : (
        <ul className="flex flex-col gap-3">
          {u.helpers.map((helper) => (
            <li key={helper.id} className="flex flex-col gap-1">
              <div className="flex flex-wrap items-center gap-3">
                <span className="font-medium">{helper.name}</span>
                <span className="mono text-xs text-secondary">{shortId(helper.id)}</span>
                {helper.by_password ? <span className="text-xs text-secondary">(paired after using the password)</span> : null}
                <button
                  type="button"
                  className="btn-secondary ml-auto px-2.5 py-1 text-xs"
                  onClick={() => run(() => support.removeHelper(helper.id))}
                >
                  Remove
                </button>
              </div>
              <p className="text-xs text-secondary">May: {summary(helper.id)}</p>
              <EditablePermissions
                view={view}
                value={helper}
                save={(next) => support.setHelperPermissions(helper.id, next)}
                run={run}
                system={{
                  who: helper.id,
                  name: helper.name,
                  granted: u.setup?.systemToolsHelpers.includes(helper.id.toLowerCase()) ?? false,
                }}
              />
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function PasswordPermissions({ view, run }: { view: SupportView; run: Run }): ReactNode {
  const u = view.unattended;
  const [password, setPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [local, setLocal] = useState("");
  const [showList, setShowList] = useState(false);
  const setNewPassword = () => {

    setLocal("");
    if (password !== confirm) {
      setLocal("The two passwords differ");
      return;
    }
    run(() => support.setPassword(password));
    setPassword("");
    setConfirm("");
  };
  return (
    <section className="flex flex-col gap-2">
      <h3 className="font-semibold">Unattended password</h3>
      <p>{u.passwordSummary}</p>
      <p className="text-xs text-secondary">
        Optional. Lets a helper who was never paired connect with this computer's ID and the password. At least{" "}
        {u.minPassword} characters. Five wrong tries pause it for 15 minutes.
      </p>
      <div className="flex flex-wrap gap-2">
        <input
          type="password"
          autoComplete="new-password"
          placeholder="New password"
          className="field max-w-48"
          value={password}
          onChange={(event) => setPassword(event.target.value)}
        />
        <input
          type="password"
          autoComplete="new-password"
          placeholder="Repeat it"
          className="field max-w-48"
          value={confirm}
          onChange={(event) => setConfirm(event.target.value)}
        />
        <button type="button" className="btn-secondary" disabled={password === ""} onClick={setNewPassword}>
          Set password
        </button>
        {u.hasPassword ? (
          <button type="button" className="btn-secondary" onClick={() => run(() => support.setPassword(null))}>
            Remove the password
          </button>
        ) : null}
      </div>
      {local ? <p className="text-danger">{local}</p> : null}
      {u.passwordNotice && !showList ? (
        <div className="rounded-md border border-subtle p-3">
          <p className="font-medium">Choose what the password allows</p>
          <p className="text-secondary">
            Today it lets a helper view and control, nothing more. You can now choose from the whole list, and a helper
            who uses the password is paired, so they come back without it.
          </p>
          <div className="mt-2 flex gap-2">
            <button type="button" className="btn-secondary" onClick={() => setShowList(true)}>
              Show the list
            </button>
            <button type="button" className="btn-secondary" onClick={() => run(() => support.dismissNotice("password"))}>
              Keep it as it is
            </button>
          </div>
        </div>
      ) : null}
      {u.hasPassword ? (
        <>
          <p className="text-xs text-secondary">
            A helper using the password is paired with exactly this when they connect, and appears under Paired helpers.
          </p>
          <EditablePermissions
            view={view}
            value={
              u.passwordPermissions ?? {
                control: true,
                secure_desktop: true,
                elevated: true,
                tools: false,
                clipboard: true,
                sound: true,
                system_tools: false,
              }
            }
            save={async (next) => {
              await support.setPasswordPermissions(next);
              if (u.passwordNotice) await support.dismissNotice("password");
            }}
            run={run}
            system={{
              who: "password",
              name: "A helper using the password",
              granted: u.setup?.systemToolsPassword ?? false,
            }}
            startOpen={showList}
            key={showList ? "open" : "closed"}
          />
        </>
      ) : null}
    </section>
  );
}

type Choice = "Automatic" | "Provider" | "Private" | "Relay";

function ConnectionSettings({ view }: { view: SupportView }): ReactNode {
  const [choice, setChoice] = useState<Choice>(view.network.mode);
  const [address, setAddress] = useState(view.network.mode === "Private" ? view.network.address : "");
  const [relay, setRelay] = useState(view.network.mode === "Relay" ? view.network.url : "");
  const [message, setMessage] = useState("");
  useEffect(() => setMessage(""), [choice]);
  const profile = (): NetworkProfile => {
    if (choice === "Automatic") return { mode: "Automatic" };
    if (choice === "Relay") return { mode: "Relay", url: relay.trim() };
    return { mode: "Private", address: address.trim() };
  };
  const save = () => {
    setMessage("");
    support
      .saveNetwork(profile())
      .then(() => setMessage("Saved. Get a code to try it with your helper."))
      .catch((err) => setMessage(String(err)));
  };
  const radio = (value: Choice, label: string) => (
    <label className="flex items-center gap-2">
      <input type="radio" name="support-network" checked={choice === value} onChange={() => setChoice(value)} />
      {label}
    </label>
  );
  const ready = choice === "Automatic" || (choice === "Relay" ? relay.trim() !== "" : address.trim() !== "");
  return (
    <section className="flex flex-col gap-2 text-sm">
      <h3 className="font-semibold">Connection</h3>
      <p className="text-secondary">Now: {view.networkLabel}</p>
      {view.networkError ? <p className="text-danger">{view.networkError}</p> : null}
      <fieldset disabled={view.sharing} className="flex flex-col gap-2">
        {radio("Automatic", "Automatic (recommended for a support call)")}
        {radio("Provider", "Set up my Tailscale or Cloudflare network")}
        {radio("Private", "Use another existing private network")}
        {radio("Relay", "Use my compatible relay server")}
        {choice === "Automatic" ? (
          <p className="text-xs text-secondary">
            Tries a direct connection with encrypted relay fallback. No provider account is needed. Public relays have
            capacity limits and no uptime guarantee.
          </p>
        ) : null}
        {choice === "Provider" ? (
          <>
            <BoundaryProviderSetup
              active
              intro="Install and connect this computer to your own provider account. Run setup on the helper's device too."
              onAddress={setAddress}
            />
            {address ? <p className="text-xs">This computer's address on that network: {address}</p> : null}
          </>
        ) : null}
        {choice === "Private" ? (
          <label>
            Local interface IP address
            <input className="field mt-1" value={address} onChange={(event) => setAddress(event.target.value)} />
            <span className="mt-1 block text-xs text-secondary">
              For an existing Headscale, WireGuard, Cloudflare private network or other routed network. Both machines
              need a permitted route. Entering an IP does not enroll either device.
            </span>
          </label>
        ) : null}
        {choice === "Relay" ? (
          <label>
            Relay URL
            <input className="field mt-1" value={relay} onChange={(event) => setRelay(event.target.value)} />
            <span className="mt-1 block text-xs text-secondary">
              A compatible iroh relay. The invitation carries it to your helper.
            </span>
          </label>
        ) : null}
        {choice === "Provider" || choice === "Private" ? (
          <p className="text-xs text-secondary">
            If this network is unavailable or the address changes, connecting fails instead of using a public relay.
          </p>
        ) : null}
        <div>
          <button type="button" className="btn-secondary" disabled={!ready} onClick={save}>
            Save connection settings
          </button>
        </div>
      </fieldset>
      {view.sharing ? <p className="text-xs text-secondary">End the session to change this.</p> : null}
      {message ? <p role="status">{message}</p> : null}
    </section>
  );
}

function CodeSettings({ view }: { view: SupportView }): ReactNode {
  const [url, setUrl] = useState(view.codeService);
  const [message, setMessage] = useState("");
  const save = () => {
    setMessage("");
    setCodeService(url)
      .then(() => setMessage("Saved"))
      .catch((err) => setMessage(String(err)));
  };
  return (
    <section className="flex flex-col gap-2 text-sm">
      <h3 className="font-semibold">Short codes</h3>
      <p className="text-secondary">
        A short code is easier to read out than a full invitation. Both people must use the same code service, and it
        can read the invitations it is given, so use one you trust.
      </p>
      <div className="flex gap-2">
        <input
          type="url"
          className="field"
          placeholder="https://codes.example.com"
          value={url}
          disabled={view.sharing}
          onChange={(event) => setUrl(event.target.value)}
        />
        <button type="button" className="btn-secondary shrink-0" disabled={view.sharing} onClick={save}>
          Save
        </button>
      </div>
      <p className="text-xs text-secondary">
        Leave empty for the shared Boundary service. Private infrastructure needs its own service here.
      </p>
      {message ? <p role="status">{message}</p> : null}
    </section>
  );
}
