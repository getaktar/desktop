// Forms inside dialogs. A dialog renders in a portal, outside its opener in
// the DOM, but React still bubbles a submit event up the component tree. So
// a dialog opened from another form (Edge sheets or Add Webhook from the
// destination form) would also submit that outer form: it saved the
// destination and closed both. Every dialog form keeps its submit to itself,
// and a form that can contain dialogs only answers submits of its own.

interface SubmitEventLike {
  target: unknown;
  currentTarget: unknown;
  preventDefault(): void;
  stopPropagation(): void;
}

/** Submit handler for a form in a dialog: no page navigation, and the event
 * doesn't reach forms further up the React tree. */
export function dialogSubmit<E extends SubmitEventLike>(handler: (event: E) => void | Promise<void>): (event: E) => void {
  return (event) => {
    event.preventDefault();
    event.stopPropagation();
    void handler(event);
  };
}

/** True when the submit came from this form itself, not from a form in a
 * dialog rendered inside it. */
export function isOwnSubmit(event: Pick<SubmitEventLike, "target" | "currentTarget">): boolean {
  return event.target === event.currentTarget;
}
