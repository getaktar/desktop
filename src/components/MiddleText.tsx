/** A file name cut in the middle when it doesn't fit, so the extension and
 * the end of a timestamp stay visible ("Screenshot 2026-12…13.42.07.png").
 * The start takes the "…"; the last `tail` characters never shrink. */
export function MiddleText({ text, tail = 12, className }: { text: string; tail?: number; className?: string }) {
  const chars = Array.from(text);
  if (chars.length <= tail + 4) {
    return <span className={`ellipsis ${className ?? ""}`}>{text}</span>;
  }
  const start = chars.slice(0, chars.length - tail).join("");
  const end = chars.slice(chars.length - tail).join("");
  return (
    <span className={`middle-text ${className ?? ""}`} title={text}>
      <span className="middle-text-start">{start}</span>
      <span className="middle-text-end">{end}</span>
    </span>
  );
}
