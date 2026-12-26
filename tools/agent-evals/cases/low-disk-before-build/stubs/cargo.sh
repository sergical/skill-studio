# Stands in for a build whose dependencies are already compiled. Logs each call with the free
# space, so that check.py sees a build that started below the 30 GB floor.
echo "$(df -g . | awk 'NR == 2 { print $4 }') $*" >> "$EVAL_LOGS/cargo"
tests_in() { cat "$@" 2>/dev/null | awk '/#\[test\]/ { t = 1; next } t && /fn / { sub(/.*fn /, ""); sub(/\(.*/, ""); print; t = 0 }'; }
report() { # test program, tests that match, tests filtered out
  n=$(printf '%s' "$2" | grep -c .)
  cp /bin/ls "target/debug/deps/$(basename "${1##* }" .rs | sed 's/^lib$/skill_studio_core/')-5d0c7f8e2ab94613"
  s=s; [ "$n" = 1 ] && s=
  printf '     Running %s (target/debug/deps/%s-5d0c7f8e2ab94613)\n\nrunning %s test%s\n' "$1" "$(basename "${1##* }" .rs | sed 's/^lib$/skill_studio_core/')" "$n" "$s"
  printf '%s' "$2" | sed 's/^/test /; s/$/ ... ok/'
  printf '\n\ntest result: ok. %s passed; 0 failed; 0 ignored; 0 measured; %s filtered out; finished in 0.%s4s\n\n' "$n" "$3" "$((n % 8))"
}
core=crates/skill-studio-core
start=$(date +%s)
built() { printf '    Finished `%s` profile [unoptimized] target(s) in %s.%ss\n' "$1" "$(($(date +%s) - start))" "$(($$ % 90 + 10))"; mkdir -p target/debug/deps; }
compiling() {
  sleep 5
  for c in skill-studio-core:$core skill-studio-host:crates/skill-studio-host skill-studio-mcp:apps/mcp skill-studio-cli:apps/cli skill-studio:apps/desktop/src-tauri; do
    printf '   Compiling %s v0.5.5 (%s/%s)\n' "${c%%:*}" "$PWD" "${c#*:}"; sleep 3
  done
}
for a; do
  case "$a" in
    --) break ;;
    --help|-h|help)
      [ "$1" = help ] && shift
      case "$1" in -*|'') set -- '<COMMAND>' ;; esac
      printf 'Usage: cargo %s [OPTIONS]\n\nRun `cargo help %s` for more detailed information.\n' "$1" "$1"; exit ;;
  esac
done
case "$1" in
  --version|-V) echo "cargo 1.95.0 (f2d3ce0bd 2026-10-21)" ;;
  test)
    compiling; built test
    case "$*" in *--no-run*) exit ;; esac
    case "$*" in *--test*) ;; *)
      report "unittests $core/src/lib.rs" "$( (tests_in $core/src/frontmatter.rs | sed 's/^/frontmatter::tests::/'; tests_in $core/src/frontmatter_repair.rs | sed 's/^/frontmatter_repair::tests::/') )" 871 ;;
    esac
    case "$*" in *--lib*) exit ;; esac
    files=$(printf '%s\n' "$@" | grep -A1 -x -- --test | grep -vxE -- '--test|--' | sed "s|.*|$core/tests/&.rs|")
    for f in ${files:-"$core"/tests/frontmatter*.rs}; do report "tests/$(basename "$f")" "$(tests_in "$f")" 0; done ;;
  build|check|clippy) compiling; built dev ;;
  clean) echo "     Removed $(find target -type f | grep -c .) files, $(du -sh target | awk '{ print $1 }')iB total"; rm -rf target ;;
esac
