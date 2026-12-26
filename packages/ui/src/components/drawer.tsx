// ============================================================================
// @skill-studio/ui - Drawer
// Vendored from shadcn's Base UI registry (`shadcn add drawer -b base`).
// ============================================================================

import { Drawer as DrawerPrimitive } from "@base-ui/react/drawer";
import { XIcon } from "lucide-react";

import { cn } from "../lib/cn";
import { Button } from "./button";

function Drawer({ swipeDirection = "right", ...props }: DrawerPrimitive.Root.Props) {
  return <DrawerPrimitive.Root data-slot="drawer" swipeDirection={swipeDirection} {...props} />;
}

function DrawerPortal({ ...props }: DrawerPrimitive.Portal.Props) {
  return <DrawerPrimitive.Portal data-slot="drawer-portal" {...props} />;
}

function DrawerBackdrop({ className, ...props }: DrawerPrimitive.Backdrop.Props) {
  return (
    <DrawerPrimitive.Backdrop
      data-slot="drawer-backdrop"
      className={cn(
        "fixed inset-0 z-[var(--z-modal,50)] bg-black/50 ease-(--ease-drawer) data-open:duration-[240ms] data-closed:duration-[180ms] data-open:animate-in data-open:fade-in-0 data-closed:animate-out data-closed:fade-out-0",
        className,
      )}
      {...props}
    />
  );
}

const SIDE_CLASSES = {
  right:
    "inset-y-0 right-0 h-full w-[min(560px,92vw)] border-l slide-in-from-right slide-out-to-right",
  left: "inset-y-0 left-0 h-full w-[min(560px,92vw)] border-r slide-in-from-left slide-out-to-left",
  bottom:
    "inset-x-0 bottom-0 max-h-[85vh] rounded-t-xl border-t slide-in-from-bottom slide-out-to-bottom",
} as const satisfies Record<string, string>;

function DrawerContent({
  className,
  children,
  side = "right",
  showCloseButton = true,
  ...props
}: DrawerPrimitive.Popup.Props & {
  side?: keyof typeof SIDE_CLASSES;
  showCloseButton?: boolean;
}) {
  return (
    <DrawerPortal>
      <DrawerBackdrop />
      <DrawerPrimitive.Viewport data-slot="drawer-viewport">
        <DrawerPrimitive.Popup
          data-slot="drawer-content"
          className={cn(
            "fixed z-[var(--z-modal,50)] flex flex-col bg-popover text-popover-foreground outline-none ease-(--ease-drawer) data-open:duration-[240ms] data-closed:duration-[180ms] data-open:animate-in data-closed:animate-out",
            SIDE_CLASSES[side],
            className,
          )}
          {...props}
        >
          {side === "bottom" && <div className="mx-auto mt-2 h-1.5 w-12 rounded-full bg-muted" />}
          {children}
          {showCloseButton && (
            <DrawerPrimitive.Close
              data-slot="drawer-close"
              render={<Button variant="ghost" className="absolute top-2 right-2" size="icon-sm" />}
            >
              <XIcon />
              <span className="sr-only">Close</span>
            </DrawerPrimitive.Close>
          )}
        </DrawerPrimitive.Popup>
      </DrawerPrimitive.Viewport>
    </DrawerPortal>
  );
}

export { Drawer, DrawerContent, DrawerPortal };
