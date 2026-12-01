import { describe, expect, it } from "vitest";
import { routeBadge, routePlace, routeWords } from "./boundaryRoute";

describe("where a Boundary route goes", () => {
  it("tells a LAN from a VPN from the internet", () => {
    expect(routePlace("192.168.1.20:5940")).toBe("lan");
    expect(routePlace("10.0.0.5:5940")).toBe("lan");
    expect(routePlace("172.20.1.2:5940")).toBe("lan");
    expect(routePlace("[fe80::1]:5940")).toBe("lan");
    expect(routePlace("[fd00::5]:5940")).toBe("lan");
    expect(routePlace("100.100.0.7:5940")).toBe("vpn");
    expect(routePlace("203.0.113.7:41000")).toBe("internet");
    expect(routePlace("172.32.0.1:5940")).toBe("internet");
    expect(routePlace("[2001:db8::1]:5940")).toBe("internet");
  });

  it("says it briefly for the toolbar", () => {
    expect(routeBadge({ route: "direct", addr: "192.168.1.20:5940" })).toBe("LAN");
    expect(routeBadge({ route: "direct", addr: "100.100.0.7:5940" })).toBe("VPN");
    expect(routeBadge({ route: "direct", addr: "203.0.113.7:41000" })).toBe("Internet");
    expect(routeBadge({ route: "direct", addr: null })).toBe("Direct");
    expect(routeBadge({ route: "relay", addr: null })).toBe("Relay");
  });

  it("says it in full, with the address, for the status details", () => {
    expect(routeWords({ route: "direct", addr: "192.168.1.20:5940" })).toBe("Direct over the LAN, 192.168.1.20:5940");
    expect(routeWords({ route: "direct", addr: "203.0.113.7:41000" })).toBe(
      "Direct over the internet (iroh hole punch), 203.0.113.7:41000",
    );
    expect(routeWords({ route: "relay", addr: null })).toBe("Through an iroh relay");
  });
});
