import { useEffect, useRef } from "react";
import type { KeyboardEvent } from "react";
import { Input } from "@skill-studio/ui";
import { useAppStore } from "../../store/appStore";

interface SkillSearchProps {
  value: string;
  onChange: (query: string) => void;
  placeholder: string;
  className: string;
}

export function SkillSearch({ value, onChange, placeholder, className }: SkillSearchProps) {
  const searchInputRef = useRef<HTMLInputElement>(null);
  const searchFocusRequest = useAppStore((state) => state.skillSearchFocusRequest);
  useEffect(() => {
    if (searchFocusRequest > 0) searchInputRef.current?.focus();
  }, [searchFocusRequest]);

  function handleSearchKeyDown(e: KeyboardEvent<HTMLInputElement>) {
    if (e.key === "Escape") {
      onChange("");
      searchInputRef.current?.blur();
    }
  }

  return (
    <Input
      ref={searchInputRef}
      className={className}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      onKeyDown={handleSearchKeyDown}
      placeholder={placeholder}
      aria-label="Filter skills"
    />
  );
}
