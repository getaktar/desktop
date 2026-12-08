// The capture delay's countdown near the pointer (#/countdown?s=3). Rust
// closes the window when the time is up.

import { useEffect, useState } from "react";

import { routeParams } from "../../lib/captures";

export default function Countdown() {
  const [left, setLeft] = useState(() => Math.max(1, Number(routeParams().get("s")) || 3));
  useEffect(() => {
    const timer = window.setInterval(() => setLeft((value) => Math.max(1, value - 1)), 1000);
    return () => window.clearInterval(timer);
  }, []);
  return (
    <div className="countdown">
      <span>{left}</span>
    </div>
  );
}
