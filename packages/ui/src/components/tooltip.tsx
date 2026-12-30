// ============================================================================
// @skill-studio/ui - Tooltip
// Vendored from shadcn's Base UI registry (`shadcn add tooltip -b base`).
// Wrap the app root in <TooltipProvider> once, near the top of the tree.
//
// Timing, for every tooltip under that one provider: the first waits 500ms, so
// a pointer crossing the page lights nothing up. For 300ms after one closes,
// the next opens at once and without its animation, so a sweep along a row of
// buttons reads label after label. Keyboard focus opens at once. The entrance
// is a 125ms fade and a scale from 0.97, from the side the trigger is on; the
// exit takes 100ms.
// ============================================================================

import { Tooltip as TooltipPrimitive } from "@base-ui/react/tooltip";

import { cn } from "../lib/cn";

function TooltipProvider({
  delay = 500,
  timeout = 300,
  ...props
}: TooltipPrimitive.Provider.Props) {
  return (
    <TooltipPrimitive.Provider
      data-slot="tooltip-provider"
      delay={delay}
      timeout={timeout}
      {...props}
    />
  );
}

function Tooltip<Payload = unknown>({
  onOpenChange,
  ...props
}: TooltipPrimitive.Root.Props<Payload>) {
  return (
    <TooltipPrimitive.Root
      data-slot="tooltip"
      onOpenChange={(open, details) => {
        // The wait before a tooltip opens can outlast its trigger: a page that covers the trigger
        // (`inert`) sends it no pointer event to end the wait. The tooltip then opened over that
        // page and took the next Escape.
        if (open && details.trigger?.closest("[inert]")) details.cancel();
        else onOpenChange?.(open, details);
      }}
      {...props}
    />
  );
}

function TooltipTrigger<Payload = unknown>({ ...props }: TooltipPrimitive.Trigger.Props<Payload>) {
  return <TooltipPrimitive.Trigger data-slot="tooltip-trigger" {...props} />;
}

function TooltipContent({
  className,
  side = "top",
  sideOffset = 4,
  align = "center",
  alignOffset = 0,
  children,
  ...props
}: TooltipPrimitive.Popup.Props &
  Pick<TooltipPrimitive.Positioner.Props, "align" | "alignOffset" | "side" | "sideOffset">) {
  return (
    <TooltipPrimitive.Portal>
      <TooltipPrimitive.Positioner
        align={align}
        alignOffset={alignOffset}
        side={side}
        sideOffset={sideOffset}
        className="isolate z-[var(--z-tooltip,50)]"
      >
        <TooltipPrimitive.Popup
          data-slot="tooltip-content"
          className={cn(
            "z-[var(--z-tooltip,50)] inline-flex w-fit max-w-xs origin-(--transform-origin) items-center gap-1.5 rounded-md bg-foreground px-3 py-1.5 text-xs text-background has-data-[slot=kbd]:pr-1.5 **:data-[slot=kbd]:relative **:data-[slot=kbd]:isolate **:data-[slot=kbd]:z-50 **:data-[slot=kbd]:rounded-sm ease-out data-open:animate-in data-open:duration-125 data-open:fade-in-0 data-open:zoom-in-97 data-closed:animate-out data-closed:duration-100 data-closed:fade-out-0 data-closed:zoom-out-97 data-[instant]:animate-none motion-reduce:animate-none",
            className,
          )}
          {...props}
        >
          {children}
          <TooltipPrimitive.Arrow
            data-slot="tooltip-arrow"
            className="z-[var(--z-tooltip,50)] size-2.5 translate-y-[calc(-50%-2px)] rotate-45 rounded-[2px] bg-foreground fill-foreground data-[side=bottom]:top-1 data-[side=inline-end]:top-1/2! data-[side=inline-end]:-left-1 data-[side=inline-end]:-translate-y-1/2 data-[side=inline-start]:top-1/2! data-[side=inline-start]:-right-1 data-[side=inline-start]:-translate-y-1/2 data-[side=left]:top-1/2! data-[side=left]:-right-1 data-[side=left]:-translate-y-1/2 data-[side=right]:top-1/2! data-[side=right]:-left-1 data-[side=right]:-translate-y-1/2 data-[side=top]:-bottom-2.5"
          />
        </TooltipPrimitive.Popup>
      </TooltipPrimitive.Positioner>
    </TooltipPrimitive.Portal>
  );
}

/** Creates a handle to connect one `Tooltip` root to many detached `TooltipTrigger`s, so a list
 * of rows can share a single tooltip instance instead of mounting one per row. */
const createTooltipHandle = TooltipPrimitive.createHandle;
type TooltipHandle<Payload = unknown> = TooltipPrimitive.Handle<Payload>;

export { Tooltip, TooltipTrigger, TooltipContent, TooltipProvider, createTooltipHandle };
export type { TooltipHandle };
