import { cn } from "@skill-studio/ui";

interface ToastMessageProps {
  text: string;
  /** The long text behind "Details": it scrolls sooner, so another toast fits beside it. */
  isDetails?: boolean;
}

/** The text under a toast's title. A long error scrolls, so the toast stays below the sidebar's
 * places. */
export function ToastMessage({ text, isDetails = false }: ToastMessageProps) {
  return (
    <div
      key={text}
      ref={addToTabOrderIfItScrolls}
      className={cn(
        "overflow-y-auto",
        isDetails ? "max-h-[min(200px,calc(100vh-520px))]" : "max-h-[200px]",
      )}
    >
      {text}
    </div>
  );
}

/** WebKit does not let the keyboard reach a box only because it scrolls. */
function addToTabOrderIfItScrolls(box: HTMLDivElement | null) {
  if (box && box.scrollHeight > box.clientHeight) box.tabIndex = 0;
}
