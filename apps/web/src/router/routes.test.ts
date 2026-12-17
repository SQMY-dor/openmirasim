import { describe, expect, it } from "vitest";
import {
  extractJoinInvite,
  parseRoute,
  scrubLegacyQueryParams,
  serializeRoute,
  type AppRoute,
} from "./routes";

describe("SPA routes", () => {
  it("preserves #join= invite hashes at highest priority without routing over them", () => {
    const parsed = parseRoute({
      pathname: "/",
      search: "?session=sess_1&approve=apr_1",
      hash: "#join=omi_secret_invite_code",
    });
    expect(parsed.joinInvite).toBe("omi_secret_invite_code");
    expect(parsed.route).toBeNull();
    expect(extractJoinInvite("#join=omi_abc")).toBe("omi_abc");
    expect(extractJoinInvite("#/chat/sess_1")).toBeNull();
  });

  it("maps legacy ?session= and ?focusApproval= / ?approve= to focus-only chat routes and never carries option", () => {
    const fromFocus = parseRoute({
      pathname: "/",
      search: "?session=sess_42&focusApproval=apr_99",
      hash: "",
    });
    expect(fromFocus.hadLegacyParams).toBe(true);
    expect(fromFocus.route).toEqual({
      pillar: "chat",
      view: "chat",
      sessionId: "sess_42",
      approvalId: "apr_99",
    });

    const fromApprove = parseRoute({
      pathname: "/",
      search: "?session=sess_42&approve=apr_77&option=allow_once",
      hash: "",
    });
    expect(fromApprove.hadLegacyParams).toBe(true);
    expect(fromApprove.route).toEqual({
      pillar: "chat",
      view: "chat",
      sessionId: "sess_42",
      approvalId: "apr_77",
    });
    expect("option" in (fromApprove.route ?? {})).toBe(false);

    expect(
      scrubLegacyQueryParams("?session=s1&approve=a1&option=allow_once&focusApproval=a2&keep=1")
    ).toBe("?keep=1");
    expect(scrubLegacyQueryParams("?session=s1&focusApproval=a1")).toBe("");
  });

  it("round-trips hash routes across home, chat, and projects pillars", () => {
    const cases: AppRoute[] = [
      { pillar: "home" },
      { pillar: "home", filter: "actionable" },
      { pillar: "chat" },
      { pillar: "chat", view: "split" },
      { pillar: "chat", sessionId: "sess_abc", view: "chat", drawer: "worktree" },
      { pillar: "chat", sessionId: "sess_abc", view: "terminal" },
      {
        pillar: "chat",
        sessionId: "sess/with space",
        view: "chat",
        turnId: "turn_3",
        approvalId: "apr_5",
      },
      { pillar: "chat", action: "new" },
      { pillar: "projects", section: "rooms", roomId: "lobby", threadId: "th_1", messageId: "m_2" },
      { pillar: "projects", section: "tasks" },
      { pillar: "projects", section: "issues", issueNumber: 42 },
      { pillar: "projects", section: "artifacts", artifactId: "art_9" },
      { pillar: "projects", section: "git-review" },
      { pillar: "projects", section: "automation", tab: "schedules" },
      { pillar: "projects", section: "board" },
      { pillar: "projects", section: "discussions" },
      { pillar: "projects", section: "files" },
      { pillar: "settings" },
      { pillar: "settings", section: "account" },
      { pillar: "settings", section: "space" },
      { pillar: "settings", section: "agents" },
      { pillar: "settings", section: "models" },
      { pillar: "settings", section: "plugins" },
      { pillar: "settings", section: "usage" },
      { pillar: "settings", section: "appearance" },
      { pillar: "settings", section: "app" },
    ];

    for (const route of cases) {
      const hash = serializeRoute(route, "hash");
      expect(hash.startsWith("#/")).toBe(true);
      const parsed = parseRoute({ pathname: "/", search: "", hash });
      expect(parsed.joinInvite).toBeNull();
      expect(parsed.route).toEqual(route);
    }
  });

  it("parses history mode paths and falls back cleanly on unknown hash paths", () => {
    expect(
      parseRoute({
        pathname: "/projects/issues/17",
        search: "",
        hash: "",
      }).route
    ).toEqual({
      pillar: "projects",
      section: "issues",
      issueNumber: 17,
    });

    expect(
      parseRoute({
        pathname: "/",
        search: "",
        hash: "#/unknown/path",
      }).route
    ).toEqual({ pillar: "chat" });

    expect(serializeRoute({ pillar: "home", filter: "unread" }, "history")).toBe(
      "/home?filter=unread"
    );
    expect(serializeRoute({ pillar: "settings", section: "plugins" }, "history")).toBe(
      "/settings/plugins"
    );
  });

  it("redirects legacy settings project sections into the unified settings pillar", () => {
    const legacyCases: Array<[string, string]> = [
      ["#/projects/usage", "usage"],
      ["#/projects/assistants", "agents"],
      ["#/projects/agents", "agents"],
      ["#/projects/hub?tab=skills", "plugins"],
      ["#/projects/invites", "space"],
      ["#/projects/security?tab=tokens", "account"],
    ];
    for (const [hash, expectedSection] of legacyCases) {
      expect(parseRoute({ pathname: "/", search: "", hash }).route).toEqual({
        pillar: "settings",
        section: expectedSection,
      });
    }
    expect(parseRoute({ pathname: "/", search: "", hash: "#/settings/unknown" }).route).toEqual({
      pillar: "settings",
    });
  });
});
