import { useState } from "react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Input,
} from "@skill-studio/ui";

interface PackForkDialogProps {
  source: string;
  onPlan: (to: string) => void;
  onClose: () => void;
}

export function PackForkDialog({ source, onPlan, onClose }: PackForkDialogProps) {
  const [to, setTo] = useState("");
  return (
    <AlertDialog open onOpenChange={(open) => !open && onClose()}>
      <AlertDialogContent className="sm:max-w-lg">
        <AlertDialogHeader>
          <AlertDialogTitle>Move {source} to a fork</AlertDialogTitle>
          <AlertDialogDescription>
            Choose the repository that will supply future updates.
          </AlertDialogDescription>
        </AlertDialogHeader>
        <form
          onSubmit={(event) => {
            event.preventDefault();
            if (to.trim()) onPlan(to.trim());
          }}
        >
          <label className="flex flex-col gap-1 text-small text-text-secondary">
            Fork repository
            <Input
              value={to}
              onChange={(event) => setTo(event.target.value)}
              placeholder="owner/repo or Git URL"
            />
          </label>
          <AlertDialogFooter className="mt-4">
            <AlertDialogCancel type="button" onClick={onClose}>
              Cancel
            </AlertDialogCancel>
            <AlertDialogAction type="submit" disabled={!to.trim()}>
              Preview move
            </AlertDialogAction>
          </AlertDialogFooter>
        </form>
      </AlertDialogContent>
    </AlertDialog>
  );
}
