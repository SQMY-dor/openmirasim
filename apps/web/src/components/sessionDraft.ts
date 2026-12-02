import type { OpenMirasimClient } from "../protocol/client";

// A client represents one authenticated connection. Single and split views share
// its session drafts in memory, including sends that finish after switching views.
const draftsByClient = new WeakMap<OpenMirasimClient, Map<string, SessionDraft>>();

export function sessionDraft(client: OpenMirasimClient, sessionId: string): SessionDraft {
  let drafts = draftsByClient.get(client);
  if (!drafts) {
    drafts = new Map();
    draftsByClient.set(client, drafts);
  }
  let draft = drafts.get(sessionId);
  if (!draft) {
    draft = new SessionDraft();
    drafts.set(sessionId, draft);
  }
  return draft;
}

export class SessionDraft {
  private snapshot = { text: "", sending: false };
  private listeners = new Set<() => void>();

  getSnapshot = () => this.snapshot;
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  private update(text: string, sending: boolean) {
    this.snapshot = { text, sending };
    for (const listener of this.listeners) listener();
  }

  edit(text: string) {
    if (text !== this.snapshot.text) this.update(text, this.snapshot.sending);
  }

  async send(onSend: (text: string) => Promise<boolean>) {
    const { text, sending } = this.snapshot;
    if (sending || !text.trim()) return;
    this.update(text, true);
    const submitted = this.snapshot;
    let accepted = false;
    try {
      accepted = await onSend(text.trim());
    } finally {
      this.update(accepted && submitted === this.snapshot ? "" : this.snapshot.text, false);
    }
  }
}
