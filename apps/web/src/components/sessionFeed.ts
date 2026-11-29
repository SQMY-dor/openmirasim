import type { EventSubscription, EventSubscriptionHandlers, OpenMirasimClient } from "../protocol/client";
import { applySessionEvent, createEmptyProjection, type SessionProjection } from "../protocol/reducer";
import type { SessionEvent, SessionStatus } from "../protocol/types";

interface FeedHandlers extends Omit<EventSubscriptionHandlers, "onEvent"> {
  onProjection: (projection: SessionProjection) => void;
  onAcceptedEvent?: (event: SessionEvent) => void;
}

/** Each subscription keeps its own contiguous cursor, including during a synchronous replay. */
export function subscribeSessionFeed(client: OpenMirasimClient, sessionId: string, status: SessionStatus, handlers: FeedHandlers) {
  let current = createEmptyProjection(sessionId, status);
  let active = true;
  let subscription: EventSubscription | undefined;
  handlers.onProjection(current);
  subscription = client.subscribeSession(sessionId, () => current.lastSeq, {
    onEvent(record) {
      if (!active || record.session_id !== sessionId) return;
      const previousSeq = current.lastSeq;
      current = applySessionEvent(current, record);
      handlers.onProjection(current);
      if (current.lastSeq > previousSeq) handlers.onAcceptedEvent?.(record);
      else if (record.seq > previousSeq) subscription?.resync?.();
    },
    onStateChange(state, error) { if (active) handlers.onStateChange(state, error); },
    onHeadSeq(seq) { if (active) handlers.onHeadSeq?.(seq); },
    onReconnectAttempt(attempt) { if (active) handlers.onReconnectAttempt?.(attempt); },
    onResync() { if (active) handlers.onResync?.(); },
    onResetCursor() {
      if (!active) return;
      current = createEmptyProjection(sessionId, status);
      handlers.onProjection(current);
      handlers.onResetCursor?.();
    },
  });
  return () => {
    active = false;
    subscription.close();
  };
}
