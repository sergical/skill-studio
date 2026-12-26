// ============================================================================
// @skill-studio/ui - Public entry point
// Re-exports the shadcn-style Base UI kit. Import styles separately from
// "@skill-studio/ui/styles" once, from the app's CSS entry.
// ============================================================================

export { cn } from "./lib/cn";

export { AgentLogo } from "./components/agent-logo";
export { Button, buttonVariants } from "./components/button";
export { Badge, badgeVariants } from "./components/badge";
export {
  Card,
  CardHeader,
  CardFooter,
  CardTitle,
  CardAction,
  CardDescription,
  CardContent,
} from "./components/card";
export { Input } from "./components/input";
export { Textarea } from "./components/textarea";
export { Checkbox } from "./components/checkbox";
export { Switch } from "./components/switch";
export { Toggle, toggleVariants } from "./components/toggle";
export { ToggleGroup, ToggleGroupItem } from "./components/toggle-group";
export { RadioGroup, RadioGroupItem } from "./components/radio-group";
export {
  Select,
  SelectContent,
  SelectItem,
  SelectScrollDownButton,
  SelectScrollUpButton,
  SelectTrigger,
  SelectValue,
} from "./components/select";
export { Tabs, TabsList, TabsTrigger, TabsContent, tabsListVariants } from "./components/tabs";
export {
  Tooltip,
  TooltipTrigger,
  TooltipContent,
  TooltipProvider,
  createTooltipHandle,
} from "./components/tooltip";
export type { TooltipHandle } from "./components/tooltip";
export { Popover, PopoverContent, PopoverTrigger } from "./components/popover";
export {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogOverlay,
  DialogPortal,
  DialogTitle,
  DialogTrigger,
} from "./components/dialog";
export {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogPortal,
  AlertDialogTitle,
} from "./components/alert-dialog";
export { Drawer, DrawerContent, DrawerPortal } from "./components/drawer";
export {
  DropdownMenu,
  DropdownMenuTrigger,
  DropdownMenuContent,
  DropdownMenuLabel,
  DropdownMenuItem,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubTrigger,
  DropdownMenuSubContent,
} from "./components/dropdown-menu";
export { Separator } from "./components/separator";
export { ScrollArea, ScrollBar } from "./components/scroll-area";
export { Collapsible, CollapsibleTrigger, CollapsiblePanel } from "./components/collapsible";
export { RefreshIndicator } from "./components/refresh-indicator";
export { Progress } from "./components/progress";
export { Kbd } from "./components/kbd";

export { KitPreview } from "./kit-preview";
