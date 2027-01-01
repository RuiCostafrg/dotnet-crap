#!/usr/bin/env bash
# Optional scan step for the GitHub Action (see action.yml). Arguments come
# from the newline-separated `args` input, one argument per line, and are
# never evaluated by a shell. The gate's exit code is recorded, not raised, so
# the SARIF upload can still run; action.yml re-raises it afterwards.
set -euo pipefail

fail() {
  echo "::error title=dotnet-crap scan::$*" >&2
  # Invalid input still publishes the documented exit-code output.
  if [[ -n "${GITHUB_OUTPUT:-}" ]]; then echo "exit-code=2" >> "$GITHUB_OUTPUT"; fi
  exit 2
}

executable=${DOTNET_CRAP_ACTION_EXECUTABLE:?executable is not set}
sarif=${DOTNET_CRAP_ACTION_SARIF:-false}
[[ "$sarif" == true || "$sarif" == false ]] || fail "sarif must be true or false"
summary=${DOTNET_CRAP_ACTION_SUMMARY:-true}
[[ "$summary" == true || "$summary" == false ]] || fail "summary must be true or false"
version=${DOTNET_CRAP_ACTION_VERSION:-}

args=()
while IFS= read -r line || [[ -n "$line" ]]; do
  line=${line%$'\r'}
  if [[ -n "${line//[[:space:]]/}" ]]; then args+=("$line"); fi
done <<< "${DOTNET_CRAP_ACTION_ARGS:-}"

# Releases from 2.1.0 write extra reports with --report, so the same scan also
# writes a JSON report for the job summary, the violations output and the
# ungated-violations warning. Older releases and `collect` (which must stay the
# first argument) run exactly as before.
gated=false
accepted=false
for arg in ${args[@]+"${args[@]}"}; do
  # After `--`, every argument is a path, even one spelled like the flag.
  if [[ "$arg" == -- ]]; then break; fi
  if [[ "$arg" == --fail-on-score ]]; then gated=true; fi
  # Writing a baseline accepts every score, so no callable would fail the gate.
  if [[ "$arg" == --write-baseline || "$arg" == --write-baseline=* ]]; then accepted=true; fi
done
extra=()
json=
if [[ "$version" =~ ^v?([0-9]+)\.([0-9]+)\. ]] \
  && (( BASH_REMATCH[1] > 2 || (BASH_REMATCH[1] == 2 && BASH_REMATCH[2] >= 1) )) \
  && [[ "${args[0]:-}" != collect ]]; then
  json=$(mktemp -d "${RUNNER_TEMP:?RUNNER_TEMP is not set}/dotnet-crap-json.XXXXXX")/report.json
  extra=(--report "json=$json")
fi

# With SARIF, one scan produces the report, so the uploaded report and the
# gate result always come from the same inputs. Options that would change or
# conflict with the SARIF report are rejected. The scan root is tracked so
# report paths can be made relative to the checkout.
scan_root=.
if [[ "$sarif" == true ]]; then
  previous=
  for arg in ${args[@]+"${args[@]}"}; do
    if [[ "$previous" == --root ]]; then scan_root=$arg; fi
    # After `--`, every argument is a path, even one spelled like an option.
    if [[ "$arg" == -- ]]; then break; fi
    previous=$arg
    case "$arg" in
      --root=*) scan_root=${arg#--root=} ;;
      --format|--format=*|--output|--output=*)
        fail "do not pass $arg in args when sarif is true; the action writes the SARIF report" ;;
    esac
  done
  report=$(mktemp -d "${RUNNER_TEMP:?RUNNER_TEMP is not set}/dotnet-crap-sarif.XXXXXX")/dotnet-crap.sarif
fi

# Scan output contains PR-controlled text (paths, function names). Suspend
# workflow commands while it prints so it cannot forge annotations or outputs.
token=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
echo "::stop-commands::$token"
warning=
set +e
if [[ "$sarif" == false ]]; then
  "$executable" ${extra[@]+"${extra[@]}"} ${args[@]+"${args[@]}"}
  status=$?
else
  "$executable" --format sarif --output "$report" ${extra[@]+"${extra[@]}"} ${args[@]+"${args[@]}"}
  status=$?
  if [[ ! -f "$report" ]]; then
    :
  elif command -v python3 >/dev/null 2>&1; then
    helper="$(dirname "${BASH_SOURCE[0]}")/sarif.py"
    python3 -I -X utf8 "$helper" "$report" "$scan_root" "${GITHUB_WORKSPACE:-$PWD}"
    case $? in
      0) ;;
      3) warning="scan root $scan_root is outside the checkout; SARIF paths stay relative to it" ;;
      *) warning="could not post-process the SARIF report; its paths stay relative to the scan root" ;;
    esac
  else
    warning="python3 is not available; SARIF paths stay relative to the scan root"
  fi
fi
set -e
echo "::$token::"
if [[ -n "$warning" ]]; then echo "::warning title=dotnet-crap scan::$warning"; fi

# 0 = pass, 1 = gate failure, anything else = invalid setup or input.
if (( status > 1 )); then status=2; fi
echo "exit-code=$status" >> "$GITHUB_OUTPUT"
if [[ -n "$json" && -f "$json" ]]; then
  if command -v python3 >/dev/null 2>&1; then
    summary_file=
    if [[ "$summary" == true ]]; then summary_file=${GITHUB_STEP_SUMMARY:-}; fi
    helper="$(dirname "${BASH_SOURCE[0]}")/summary.py"
    python3 -I -X utf8 "$helper" "$json" "$status" "$gated" "$accepted" "$summary_file" "$GITHUB_OUTPUT" \
      || echo "::warning title=dotnet-crap scan::could not summarize the JSON report"
  else
    echo "::warning title=dotnet-crap scan::python3 is not available; no job summary was written"
  fi
fi
if [[ "$sarif" == true && -f "$report" ]]; then
  echo "sarif-file=$report" >> "$GITHUB_OUTPUT"
fi
