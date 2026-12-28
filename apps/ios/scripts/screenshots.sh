#!/usr/bin/env bash
# Renders the app's pages with sample data in the Simulator, light and dark, into
# target/agent/ios/ at the repository root. Uses (and creates once) a Simulator of its own,
# "Rivulet <device type>", so no other simulator is touched. Builds first unless --no-build.
# iPhone Air by default; --device-type com.apple.CoreSimulator.SimDeviceType.iPhone-Duo for the foldable.
#
#   scripts/screenshots.sh [--no-build] [--device-type <simctl device type>] [--only <name prefix>]
#   scripts/screenshots.sh [--no-build] --showcase <directory of site icons>
#
# --showcase takes the pictures of the READMEs and the manual (docs/public/shots) instead. The icons
# are a file for each site, named after its domain; they are not kept in the repository.
set -euo pipefail

build=1
icons=
only=
type=com.apple.CoreSimulator.SimDeviceType.iPhone-Air
while [ $# -gt 0 ]; do
  case "$1" in
    --no-build) build= ;;
    --device-type) type="$2"; shift ;;
    --only) only="$2"; shift ;;
    --showcase) icons=$(cd "$2" && pwd); shift ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
  shift
done
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/../.." && pwd)
out=$root/target/agent/ios
mkdir -p "$out"
[ -n "$build" ] && "$here/scripts/build.sh" sim
app=$(ls -d "$here/build/sim/Build/Products/"*/Rivulet.app)
bundle=$(/usr/libexec/PlistBuddy -c 'Print CFBundleIdentifier' "$app/Info.plist")

name="Rivulet ${type##*.}"
# A foldable has two displays; the phone-sized one.
display=
[ "${type##*.}" = iPhone-Duo ] && display=1
udid=$(xcrun simctl list devices -j | python3 -c "
import json,sys
for rt in json.load(sys.stdin)['devices'].values():
    for d in rt:
        if d['name']=='$name' and d['isAvailable']: print(d['udid']); sys.exit()")
[ -n "$udid" ] || udid=$(xcrun simctl create "$name" "$type")
xcrun simctl boot "$udid" 2>/dev/null || true
xcrun simctl bootstatus "$udid" -b >/dev/null
xcrun simctl status_bar "$udid" override --time 9:41 --batteryState charged --batteryLevel 100 \
  --wifiBars 3 --cellularBars 4
xcrun simctl install "$udid" "$app"

trap 'xcrun simctl ui "$udid" content_size large' EXIT
shot() { # <file> <launch arguments...>
  local file=$1; shift
  case "$file" in "$only"*) ;; *) return ;; esac
  xcrun simctl terminate "$udid" "$bundle" 2>/dev/null || true
  xcrun simctl launch "$udid" "$bundle" "$@" >/dev/null
  sleep "${SETTLE:-4}"
  xcrun simctl io "$udid" screenshot --type=png ${icons:+--mask=alpha} ${display:+--display=$display} "$out/$file.png" >/dev/null
  echo "  $out/$file.png"
}
if [ -n "$icons" ]; then
  # A 24-hour clock would read 09:41. The status bar takes the setting when it starts; the app keeps 24 hours.
  xcrun simctl spawn "$udid" defaults write -g AppleICUForce12HourTime -bool YES
  trap 'xcrun simctl spawn "$udid" defaults delete -g AppleICUForce12HourTime; xcrun simctl shutdown "$udid"' EXIT
  xcrun simctl shutdown "$udid"
  xcrun simctl boot "$udid"
  xcrun simctl bootstatus "$udid" -b >/dev/null
  xcrun simctl status_bar "$udid" override --time 9:41 --batteryState discharging --batteryLevel 100 \
    --wifiBars 3 --cellularBars 4
  sample=(-sample YES -siteIcons "$icons" -AppleICUForce12HourTime NO -AppleICUForce24HourTime YES)
  # The insight tab looks back from now: always from the afternoon, with last evening in view.
  ahead=$((16 - 10#$(date -u +%H)))
  [ $ahead -lt -12 ] && ahead=$((ahead + 24))
  export SIMCTL_CHILD_TZ=Etc/GMT$(printf '%+d' $((-ahead)))
  for appearance in light dark; do
    xcrun simctl ui "$udid" appearance "$appearance"
    shot "iphone-home-$appearance" "${sample[@]}" -range hour -home rule -notices none -wireguard working
    shot "iphone-insight-$appearance" "${sample[@]}" -tab insight -insightMode discoveries -report slow
    shot "iphone-rules-$appearance" "${sample[@]}" -tab rules -rules notes
    for page in home insight rules; do
      picture=iphone-$page-$appearance
      # The display's corners are cut out with soft edges, and its wide colors become sRGB.
      magick "$out/$picture.png" -profile "/System/Library/ColorSync/Profiles/sRGB Profile.icc" -resize '900x1954!' -strip "$out/$picture-small.png"
      cwebp -quiet -q 85 -alpha_q 100 "$out/$picture-small.png" -o "$root/docs/public/shots/$picture.webp"
    done
  done
  xcrun simctl terminate "$udid" "$bundle" 2>/dev/null || true
  exit
fi
for appearance in light dark; do
  xcrun simctl ui "$udid" appearance "$appearance"
  # The traffic chart in each range; then without a range: the last one chosen stays.
  for range in minute hour day; do
    shot "traffic-$range-$appearance" -sample YES -range "$range"
  done
  shot "traffic-remembered-$appearance" -sample YES
  # An hour, the fullest chart, for the shots after.
  xcrun simctl terminate "$udid" "$bundle" 2>/dev/null || true
  xcrun simctl launch "$udid" "$bundle" -sample YES -range hour >/dev/null
  sleep "${SETTLE:-4}"
  xcrun simctl terminate "$udid" "$bundle" 2>/dev/null || true
  shot "home-$appearance" -sample YES
  # A long network name gives way to the readings beside it.
  shot "home-long-network-$appearance" -sample YES -wifiName Riverside-Guest-5G-Extended-Room-301
  shot "home-lower-$appearance" -sample YES -homeScroll bottom
  shot "home-stopped-$appearance" -sampleStopped YES
  for scenario in direct global edge; do
    shot "home-$scenario-$appearance" -sample YES -home "$scenario"
  done
  # A figure's details and the device's activity, as the sheets they open in.
  shot "home-reading-$appearance" -sample YES -homeOpen reading
  shot "home-network-$appearance" -sample YES -homeScroll bottom -homeOpen network
  shot "home-day-$appearance" -sample YES -homeOpen day
  shot "home-activity-$appearance" -sample YES -homeOpen activity
  # The shared conclusions sample at every level: home, the details it opens, 最近.
  levels=(-sample YES -home levels -conclusions "$root/apps/fixtures/conclusions")
  shot "levels-home-$appearance" "${levels[@]}"
  shot "levels-home-notices-$appearance" "${levels[@]}" -homeOpen notices
  shot "levels-home-lower-$appearance" "${levels[@]}" -homeScroll bottom
  shot "levels-network-$appearance" "${levels[@]}" -tab insight -insightMode statistics -openObject network:
  shot "levels-node-$appearance" "${levels[@]}" -tab insight -insightMode statistics -openObject node:company-naive
  shot "levels-recent-$appearance" "${levels[@]}" -tab insight -insightMode statistics -openObject recent
  shot "nodes-$appearance" -sample YES -tab nodes
  shot "nodes-members-$appearance" -sample YES -tab nodes -nodesScope proxy
  shot "nodes-groups-$appearance" -sample YES -tab nodes -home rule
  shot "nodes-auto-$appearance" -sample YES -tab nodes -home rule -nodesScope auto
  shot "nodes-source-$appearance" -sample YES -tab nodes -nodesScope source:airport
  shot "nodes-all-$appearance" -sample YES -tab nodes -nodesScope all
  shot "nodes-cleaning-$appearance" -sample YES -tab nodes -openSource airport -sourceTab cleaning
  shot "nodes-source-settings-$appearance" -sample YES -tab nodes -openSource airport -sourceTab settings
  shot "nodes-edit-$appearance" -sample YES -tab nodes -editNode tokyo-naive
  shot "nodes-edit-lower-$appearance" -sample YES -tab nodes -editNode tokyo-naive -editorScroll bottom
  shot "nodes-group-$appearance" -sample YES -tab nodes -editNode proxy
  shot "nodes-library-$appearance" -sample YES -tab nodes -editNode proxy -groupLibrary YES
  shot "rules-$appearance" -sample YES -tab rules
  shot "rules-lower-$appearance" -sample YES -tab rules -rulesScroll bottom
  shot "rules-query-$appearance" -sample YES -tab rules -ruleQuery www.example.com
  shot "rules-edit-$appearance" -sample YES -tab rules -editRule 6
  shot "rules-edit-lower-$appearance" -sample YES -tab rules -editRule 6 -editorScroll bottom
  shot "rules-network-$appearance" -sample YES -tab rules -newRule "network_type=wifi,cellular;wifi_ssid"
  shot "rules-network-withheld-$appearance" -sample YES -tab rules -wifiName "" -newRule "network_type=wifi;wifi_ssid=home-5g"
  shot "rules-sets-$appearance" -sample YES -tab rules -rulesTab sets
  shot "rules-set-form-$appearance" -sample YES -tab rules -rulesTab sets -editRuleSet ads
  shot "rules-set-form-cn-$appearance" -sample YES -tab rules -rulesTab sets -editRuleSet cn
  shot "rules-set-form-cn-shown-$appearance" -sample YES -tab rules -rulesTab sets -editRuleSet cn -showSecrets YES
  # The insight views: connections with their filters and details, statistics by topic and
  # time, what stood out, and the errors grouped by the moment they happened.
  links=(-sample YES -tab insight -insightMode links -insightScope all)
  shot "links-$appearance" "${links[@]}" -connections active
  shot "links-failed-$appearance" "${links[@]}" -connections failures -insightShow failed
  shot "links-filter-$appearance" "${links[@]}" -connections active -insightFilter YES
  shot "links-detail-$appearance" "${links[@]}" -connections active -openFlow 1
  shot "links-detail-failed-$appearance" "${links[@]}" -connections failures -openFlow failed
  shot "links-reroute-$appearance" "${links[@]}" -connections active -openFlow 1 -reroute YES
  # The details on the real data sample: reused through a node, direct and new, with its transfer.
  real=("${links[@]}" -realFlows "$root/apps/fixtures/insight-vm")
  shot "links-real-$appearance" "${real[@]}"
  shot "links-real-reused-$appearance" "${real[@]}" -openFlow id:2463
  shot "links-real-direct-$appearance" "${real[@]}" -openFlow id:2399
  shot "links-real-transfer-$appearance" "${real[@]}" -openFlow id:2400
  shot "links-real-transfer-lower-$appearance" "${real[@]}" -openFlow id:2400 -detailScroll bottom
  stats=(-sample YES -tab insight -insightMode statistics)
  data=("${stats[@]}" -statisticsScope 24 -realStatistics "$root/apps/fixtures")
  shot "statistics-$appearance" "${data[@]}"
  shot "statistics-lower-$appearance" "${data[@]}" -statisticsScroll bottom
  shot "statistics-failed-$appearance" "${data[@]}" -statisticsFilter failed
  for topic in exits networks events; do
    shot "statistics-$topic-$appearance" "${data[@]}" -statisticsTopic "$topic"
  done
  shot "statistics-target-$appearance" "${data[@]}" -statisticsOpen cloudflare.com
  shot "statistics-exit-$appearance" "${stats[@]}" -statisticsTopic exits -statisticsOpen tokyo-naive
  shot "statistics-live-$appearance" "${stats[@]}" -connections active -statisticsScope live
  shot "statistics-live-target-$appearance" "${stats[@]}" -connections active -statisticsScope live -statisticsOpen YouTube
  found=(-sample YES -tab insight -insightMode discoveries)
  shot "discoveries-$appearance" "${found[@]}" -insight service
  shot "discoveries-detail-$appearance" "${found[@]}" -insight service -openDiscovery 1
  shot "discoveries-week-$appearance" "${found[@]}" -discoveryScope week
  shot "review-$appearance" "${stats[@]}" -connections failures -insightReview YES
  shot "review-burst-$appearance" "${stats[@]}" -connections failures -insightReview YES -reviewOpen YES
  # An object's own page, opened from a figure on the home page.
  shot "object-node-$appearance" "${stats[@]}" -insight node -openObject node:tokyo-naive
  shot "object-node-lower-$appearance" "${stats[@]}" -insight node -openObject node:tokyo-naive -objectScroll bottom
  shot "object-service-$appearance" "${stats[@]}" -insight service -openObject service:Netflix
  shot "object-network-$appearance" "${stats[@]}" -insight ipv6 -openObject network:
  shot "object-recent-$appearance" "${stats[@]}" -openObject recent
  shot "diagnose-$appearance" -sample YES -tab diagnose -diagnose www.example.com:443
  shot "config-$appearance" -sample YES -tab config
  shot "config-refused-$appearance" -sample YES -tab config -profile 日常 -sources refused
  shot "config-several-$appearance" -sample YES -tab config -profile 日常 -sources several
  shot "config-text-$appearance" -sample YES -tab config -configTab text
  shot "config-stopped-$appearance" -sampleStopped YES -tab config
  shot "config-lower-$appearance" -sample YES -tab config -configScroll bottom
  shot "config-import-$appearance" -sample YES -tab config -import YES
  shot "logs-$appearance" -sample YES -tab logs
  shot "logs-errors-$appearance" -sample YES -tab logs -logErrors YES
  shot "logs-line-$appearance" -sample YES -tab logs -openLog 2
  shot "more-$appearance" -sample YES -tab more
  shot "more-proxy-$appearance" -sample YES -tab more -localProxy YES
  shot "more-empty-$appearance" -sample YES -endpoints none -tab more
  shot "tailscale-$appearance" -sample YES -tab more -endpoint ts
  shot "tailscale-login-$appearance" -sample YES -tailscale login -tab more -endpoint ts
  shot "tailscale-peer-$appearance" -sample YES -tab more -endpoint ts -openPeer 1
  shot "tailscale-peer2-$appearance" -sample YES -tab more -endpoint ts -openPeer 2
  shot "tailscale-form-$appearance" -sample YES -tab more -endpoint ts -endpointForm YES
  shot "wireguard-$appearance" -sample YES -wireguard working -tab more -endpoint wg
  shot "wireguard-off-$appearance" -sample YES -tab more -endpoint wg
  shot "wireguard-peer-$appearance" -sample YES -wireguard working -tab more -endpoint wg -openPeer 1
  shot "wireguard-form-$appearance" -sample YES -tab more -endpoint wg -endpointForm YES
  shot "wireguard-add-$appearance" -sample YES -tab more -addEndpoint wireguard
  # The same at the largest usual type size and at an accessibility one.
  for size in extra-extra-extra-large accessibility-large; do
    xcrun simctl ui "$udid" content_size "$size"
    [ "$size" = accessibility-large ] && large=accessible || large=large
    shot "tailscale-$large-$appearance" -sample YES -tab more -endpoint ts
    shot "tailscale-peer-$large-$appearance" -sample YES -tab more -endpoint ts -openPeer 1
    shot "wireguard-$large-$appearance" -sample YES -wireguard working -tab more -endpoint wg
    shot "wireguard-off-$large-$appearance" -sample YES -tab more -endpoint wg
    shot "wireguard-peer-$large-$appearance" -sample YES -wireguard working -tab more -endpoint wg -openPeer 1
  done
  xcrun simctl ui "$udid" content_size large
  shot "settings-$appearance" -sample YES -tab settings
  shot "settings-notifications-$appearance" -sample YES -tab settings -settingsOpen notifications
  shot "settings-lower-$appearance" -sample YES -tab settings -settingsScroll bottom
done
xcrun simctl terminate "$udid" "$bundle" 2>/dev/null || true
