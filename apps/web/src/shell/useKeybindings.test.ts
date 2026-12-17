import { describe, expect, it } from "vitest";
import { matchKeybinding, type KeyEventLike } from "./useKeybindings";

function keyEvent(overrides: Partial<KeyEventLike>): KeyEventLike {
  return {
    key: "",
    ctrlKey: false,
    metaKey: false,
    shiftKey: false,
    altKey: false,
    isComposing: false,
    target: null,
    ...overrides,
  };
}

describe("useKeybindings matcher", () => {
  it("matches all workspace shortcuts with Ctrl or Meta", () => {
    expect(matchKeybinding(keyEvent({ ctrlKey: true, key: "k" }))).toBe("commandPalette");
    expect(matchKeybinding(keyEvent({ metaKey: true, key: "K" }))).toBe("commandPalette");
    expect(matchKeybinding(keyEvent({ ctrlKey: true, key: "," }))).toBe("openSettings");
    expect(matchKeybinding(keyEvent({ metaKey: true, key: "," }))).toBe("openSettings");
    expect(matchKeybinding(keyEvent({ ctrlKey: true, key: "1" }))).toBe("pillarHome");
    expect(matchKeybinding(keyEvent({ ctrlKey: true, key: "2" }))).toBe("pillarChat");
    expect(matchKeybinding(keyEvent({ ctrlKey: true, key: "3" }))).toBe("pillarProjects");
    expect(matchKeybinding(keyEvent({ ctrlKey: true, key: "\\" }))).toBe("toggleSplit");
    expect(matchKeybinding(keyEvent({ ctrlKey: true, key: "j" }))).toBe("toggleTerminal");
    expect(matchKeybinding(keyEvent({ ctrlKey: true, key: "b" }))).toBe("toggleSidebar");
    expect(matchKeybinding(keyEvent({ ctrlKey: true, shiftKey: true, key: "D" }))).toBe(
      "toggleWorktree"
    );
    expect(matchKeybinding(keyEvent({ ctrlKey: true, shiftKey: true, key: "I" }))).toBe(
      "toggleInspector"
    );
  });

  it("ignores IME composition and Alt-modified events", () => {
    expect(matchKeybinding(keyEvent({ ctrlKey: true, key: "k", isComposing: true }))).toBeNull();
    expect(matchKeybinding(keyEvent({ ctrlKey: true, key: "k", keyCode: 229 }))).toBeNull();
    expect(matchKeybinding(keyEvent({ ctrlKey: true, altKey: true, key: "k" }))).toBeNull();
  });

  it("lets non-Shift shortcuts pass through to xterm while allowing Ctrl+Shift escape hotkeys", () => {
    const fakeXtermTarget = {
      classList: { contains: (cls: string) => cls === "xterm-helper-textarea" },
      closest: (sel: string) => (sel === ".xterm" ? {} : null),
    } as unknown as EventTarget;

    expect(matchKeybinding(keyEvent({ ctrlKey: true, key: "k", target: fakeXtermTarget }))).toBeNull();
    expect(matchKeybinding(keyEvent({ ctrlKey: true, key: ",", target: fakeXtermTarget }))).toBeNull();
    expect(matchKeybinding(keyEvent({ ctrlKey: true, key: "b", target: fakeXtermTarget }))).toBeNull();
    expect(matchKeybinding(keyEvent({ ctrlKey: true, key: "j", target: fakeXtermTarget }))).toBeNull();
    expect(
      matchKeybinding(
        keyEvent({ ctrlKey: true, shiftKey: true, key: "D", target: fakeXtermTarget })
      )
    ).toBe("toggleWorktree");
    expect(
      matchKeybinding(
        keyEvent({ ctrlKey: true, shiftKey: true, key: "I", target: fakeXtermTarget })
      )
    ).toBe("toggleInspector");
  });
});
