/**
 * What a network scan sends, said before the first one starts (#134).
 *
 * A scan connects to every address in a range, on the VNC, Remote Desktop and
 * Boundary ports, and asks the computers that answer for their names. Network
 * monitoring and intrusion detection tools report exactly that pattern as a
 * port scan, and one reporter's office treated it as a security incident. So
 * every way of starting a scan (the Scan network button and its menu, the
 * empty library's buttons, the command palette, onboarding) goes through
 * `DiscoveryContext.startScan`, which shows this until the person ticks
 * "Don't ask again" and continues.
 *
 * Cancel starts nothing and stores nothing, even with the box ticked: only a
 * person who has read this and chosen to scan stops being asked.
 */
import { useState, type ReactNode } from "react";
import { Dialog } from "./primitives";
import { useT } from "../i18n";

export interface ScanNoticeProps {
  /** `go`: start the scan. `dontAsk`: the box was ticked when they chose. */
  onAnswer: (go: boolean, dontAsk: boolean) => void;
}

export function ScanNotice({ onAnswer }: ScanNoticeProps): ReactNode {
  const t = useT();
  // Ticked to begin with, so reading this once is enough for a person who
  // continues; untick it to be asked before every scan.
  const [dontAsk, setDontAsk] = useState(true);
  return (
    <Dialog
      title={t("Before you scan this network")}
      onClose={() => onAnswer(false, false)}
      width={480}
      initialFocusSelector="[data-cancel]"
    >
      <div className="space-y-3" data-scan-notice>
        <p className="text-sm text-secondary">
          {t("A scan connects to every address on the network you pick, looking for computers that accept remote connections. It tries port 5900 for VNC, 3389 for Remote Desktop and 5940 for Boundary on each address, at up to 500 connections a second. Computers that answer are then asked for their names over NetBIOS, LLMNR and mDNS, and, if Look up names from other services is on, over RPC on port 135 and the Remote Desktop certificate.")}
        </p>
        <p className="text-sm text-primary">
          {t("Network monitoring and intrusion detection tools see this as a port scan, and many will raise an alert. On a work or shared network, check with whoever runs it before you scan.")}
        </p>
        <p className="text-xs text-tertiary">
          {t("Nothing is sent until you choose Scan. Saved computers and addresses you type work without scanning.")}
        </p>
        <label className="flex cursor-pointer items-start gap-2.5 text-sm text-primary">
          <input
            type="checkbox"
            data-dont-ask
            className="mt-0.5"
            checked={dontAsk}
            onChange={(e) => setDontAsk(e.target.checked)}
          />
          <span>{t("Don't ask again")}</span>
        </label>
        <div className="flex justify-end gap-2 pt-1">
          <button type="button" className="btn-secondary" data-cancel onClick={() => onAnswer(false, false)}>
            {t("Cancel")}
          </button>
          <button type="button" className="btn-primary" data-confirm onClick={() => onAnswer(true, dontAsk)}>
            {t("Scan")}
          </button>
        </div>
      </div>
    </Dialog>
  );
}
