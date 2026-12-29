import { useEffect, useState } from "react";
import { X } from "lucide-react";
import { answerCallCard, getCallCard, subscribeEvent, type CallCard } from "../lib/ipc";

interface CallCardViewProps {
  card: CallCard;
  secondsLeft: number | null;
  onAnswer: (action: string) => void;
}

function describe(card: CallCard, secondsLeft: number | null): { title: string; detail: string } {
  switch (card.kind) {
    case "offer":
      return {
        title: card.headline,
        detail: card.meeting ?? "Start Meeting Mode to record and transcribe?",
      };
    case "started":
      return { title: "Recording this call", detail: `Meeting Mode started for ${card.app}.` };
    case "ending":
      return {
        title: `${card.app} call ended`,
        detail: `Meeting Mode stops in ${secondsLeft ?? card.seconds} s.`,
      };
    case "check_in": {
      const hours = Math.floor(card.minutes / 60);
      const minutes = card.minutes % 60;
      const time = [hours ? `${hours} h` : "", minutes ? `${minutes} min` : ""]
        .filter(Boolean)
        .join(" ");
      return { title: "Still recording", detail: `This meeting has been recording for ${time}.` };
    }
  }
}

export function CallCardView({ card, secondsLeft, onAnswer }: CallCardViewProps) {
  const { title, detail } = describe(card, secondsLeft);
  const button = (action: string, label: string, primary = false) => (
    <button
      type="button"
      className={`ow-btn ow-btn--sm ${primary ? "ow-btn--primary" : "ow-btn--neutral"}`}
      onClick={() => onAnswer(action)}
    >
      {label}
    </button>
  );
  return (
    <div className="ow-call-card" role="alertdialog" aria-label={title}>
      <div className="ow-row ow-row--between" style={{ gap: "8px" }}>
        <strong style={{ fontSize: "14px" }}>{title}</strong>
        {card.kind !== "ending" && (
          <button
            type="button"
            className="ow-btn ow-btn--ghost ow-btn--icon"
            aria-label="Close"
            onClick={() => onAnswer("close")}
          >
            <X size={14} />
          </button>
        )}
      </div>
      <div className="ow-muted" style={{ fontSize: "12.5px" }}>
        {detail}
      </div>
      <div className="ow-row ow-row--wrap" style={{ gap: "6px", marginTop: "auto" }}>
        {card.kind === "offer" && (
          <>
            {button("start", "Start Meeting Mode", true)}
            {card.canAlwaysRecord && button("always_record", `Always for ${card.app}`)}
            {button("dont_offer", `Never for ${card.app}`)}
          </>
        )}
        {card.kind === "started" && button("stop", "Stop recording")}
        {card.kind === "ending" && (
          <>
            {button("keep", "Keep recording", true)}
            {button("stop", "Stop now")}
          </>
        )}
        {card.kind === "check_in" && (
          <>
            {button("close", "Keep recording", true)}
            {button("stop", "Stop")}
          </>
        )}
      </div>
    </div>
  );
}

/** Seconds a card stays without an answer. A countdown closes when the app says so. */
function lifetime(card: CallCard): number {
  if (card.kind === "offer") return card.seconds;
  return card.kind === "check_in" ? 30 : 12;
}

export function CallCardWindow() {
  const [card, setCard] = useState<CallCard | null>(null);
  const [secondsLeft, setSecondsLeft] = useState<number | null>(null);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;
    void subscribeEvent("call:card", (ev) => active && setCard(ev.card)).then((fn) => {
      if (active) unlisten = fn;
      else fn();
      // The card that opened this window was sent before it could listen.
      return getCallCard().then((open) => active && setCard((shown) => shown ?? open));
    });
    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    if (!card) return;
    const seconds = card.kind === "ending" ? card.seconds : lifetime(card);
    const until = Date.now() + seconds * 1000;
    setSecondsLeft(seconds);
    const timer = setInterval(() => {
      const left = Math.max(0, Math.ceil((until - Date.now()) / 1000));
      setSecondsLeft(left);
      if (left === 0) {
        clearInterval(timer);
        if (card.kind !== "ending") void answerCallCard("timeout");
      }
    }, 250);
    return () => clearInterval(timer);
  }, [card]);

  if (!card) return null;
  return (
    <CallCardView
      card={card}
      secondsLeft={secondsLeft}
      onAnswer={(action) => void answerCallCard(action)}
    />
  );
}
