// What's drawn over the recorded area (the Mac repo's
// docs/recording-tools.md, part 2): a ring where the mouse is pressed
// (another color for right clicks, 0.4 s), a soft yellow circle that
// follows the pointer, and the keys pressed in a pill at the bottom
// center (1.5 s; typed text grouped into words). A click-through window
// that's part of the recording; src-tauri/src/recording/tools.rs sends
// the input, already in this window's pixels.

import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState } from "react";

import { routeParams } from "../../lib/captures";
import { recordingInputEvent, type RecordingEffect } from "../../lib/recording";

const RING_MS = 400;
const PILL_MS = 1500;

interface Ring {
  id: number;
  x: number;
  y: number;
  right: boolean;
}

interface Pill {
  id: number;
  text: string;
  typed: boolean;
  at: number;
}

export default function RecordingEffects() {
  const params = routeParams();
  const showCursor = params.get("cursor") === "1";
  const [rings, setRings] = useState<Ring[]>([]);
  const [pointer, setPointer] = useState<{ x: number; y: number } | null>(null);
  const [pill, setPill] = useState<Pill | null>(null);
  const next = useRef(0);

  useEffect(() => {
    const unlisten = listen<RecordingEffect>(recordingInputEvent, ({ payload }) => {
      if (payload.kind === "click") {
        const ring = { id: next.current++, x: payload.x, y: payload.y, right: payload.right };
        setRings((current) => [...current, ring]);
        window.setTimeout(() => setRings((current) => current.filter((item) => item.id !== ring.id)), RING_MS);
        setPointer({ x: payload.x, y: payload.y });
      } else if (payload.kind === "move") {
        setPointer({ x: payload.x, y: payload.y });
      } else {
        const now = Date.now();
        setPill((current) => {
          // Typed text keeps growing while it comes quickly, as words.
          if (payload.typed && current?.typed && now - current.at < PILL_MS) {
            const text = (current.text + payload.text).slice(-40);
            return { ...current, text, at: now };
          }
          return { id: next.current++, text: payload.text, typed: payload.typed, at: now };
        });
      }
    });
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, []);

  // The pill fades 1.5 s after the last key.
  useEffect(() => {
    if (!pill) return;
    const timer = window.setTimeout(() => setPill((current) => (current && Date.now() - current.at >= PILL_MS ? null : current)), PILL_MS + 20);
    return () => window.clearTimeout(timer);
  }, [pill]);

  return (
    <div className="recording-effects">
      {showCursor && pointer && <div className="effects-cursor" style={{ left: pointer.x, top: pointer.y }} />}
      {rings.map((ring) => (
        <div key={ring.id} className={`effects-ring${ring.right ? " right" : ""}`} style={{ left: ring.x, top: ring.y }} />
      ))}
      {pill && (
        <div key={`${pill.id}-${pill.at}`} className="effects-pill">
          {pill.typed ? <span className="typed">{pill.text}</span> : pill.text.split(" ").map((part, index) => <kbd key={index}>{part}</kbd>)}
        </div>
      )}
    </div>
  );
}
