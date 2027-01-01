interface ToastMessageProps {
  text: string;
}

/** The text under a toast's title. A long error scrolls, so the toast stays below the sidebar's
 * places. */
export function ToastMessage({ text }: ToastMessageProps) {
  return (
    <div key={text} ref={addToTabOrderIfItScrolls} className="max-h-[200px] overflow-y-auto">
      {text}
    </div>
  );
}

/** WebKit does not let the keyboard reach a box only because it scrolls. */
function addToTabOrderIfItScrolls(box: HTMLDivElement | null) {
  if (box && box.scrollHeight > box.clientHeight) box.tabIndex = 0;
}
