;; 沙盒限額測試用的最小 WIT 0.6 `widget` world 元件（手寫 WAT，只供 deskkit-runtime 單元測試）。
;;
;; 匯出型別與 `wit/widget.wit` 結構完全相同（wasmtime 以結構比對匯出函式型別）；
;; 不匯入任何宿主介面。`on-wakeup(timestamp-ms)` 依參數做不同的事：
;;   1 => 無窮迴圈（應被 Fuel 或 Epoch 中止）
;;   2 => memory.grow 128 頁（1 + 128 頁 > 8 MiB，應失敗）；回傳是否成長成功
;;   3 => memory.grow 127 頁（剛好 8 MiB，應成功）；回傳是否成長成功
;;   4 => unreachable（一般故障）
;;   5 => 回傳這個實例是否收過遙測
;;   其他 => 回傳 true
(component
  (core module $m
    (memory (export "memory") 1)
    (global $bump (mut i32) (i32.const 1024))
    (global $fed (mut i32) (i32.const 0))

    (func (export "realloc") (param $old i32) (param $old_size i32) (param $align i32) (param $new_size i32) (result i32)
      (local $p i32)
      (local.set $p
        (i32.and
          (i32.add (global.get $bump) (i32.sub (local.get $align) (i32.const 1)))
          (i32.xor (i32.sub (local.get $align) (i32.const 1)) (i32.const -1))))
      (global.set $bump (i32.add (local.get $p) (local.get $new_size)))
      (if (i32.gt_u (global.get $bump) (i32.mul (memory.size) (i32.const 65536)))
        (then
          (if (i32.eq
                (memory.grow
                  (i32.add
                    (i32.shr_u
                      (i32.sub (global.get $bump) (i32.mul (memory.size) (i32.const 65536)))
                      (i32.const 16))
                    (i32.const 1)))
                (i32.const -1))
            (then unreachable))))
      (if (i32.ne (local.get $old_size) (i32.const 0))
        (then (memory.copy (local.get $p) (local.get $old) (local.get $old_size))))
      (local.get $p))

    ;; result<_, string>：位址 16 起的判別值為 0（ok）
    (func (export "on-init") (param i32 i32) (result i32)
      (i32.store8 (i32.const 16) (i32.const 0))
      (i32.const 16))
    (func (export "on-config-changed") (param i32 i32) (result i32)
      (i32.store8 (i32.const 16) (i32.const 0))
      (i32.const 16))
    (func (export "on-telemetry") (param i32) (result i32)
      (global.set $fed (i32.const 1))
      (i32.const 1))
    (func (export "on-wakeup") (param $t i64) (result i32)
      (if (i64.eq (local.get $t) (i64.const 1))
        (then (loop $spin (br $spin))))
      (if (i64.eq (local.get $t) (i64.const 2))
        (then (return (i32.ne (memory.grow (i32.const 128)) (i32.const -1)))))
      (if (i64.eq (local.get $t) (i64.const 3))
        (then (return (i32.ne (memory.grow (i32.const 127)) (i32.const -1)))))
      (if (i64.eq (local.get $t) (i64.const 4))
        (then unreachable))
      (if (i64.eq (local.get $t) (i64.const 5))
        (then (return (global.get $fed))))
      (i32.const 1))
    (func (export "on-action") (param i32 i32 i32 i32 i32) (result i32) (i32.const 0))
    ;; list<ui-node>：位址 32 起為 (ptr, len)。依 frame-context 的 timestamp-ms（第 7 個參數）：
    ;;   2      => 600 個全零節點（全零的 ui-node 是合法的 vstack）：超過節點數上限
    ;;   3      => 成長到 8 MiB 並宣稱回傳 60000 個節點：超過 hostcall fuel，宿主配置前就中止
    ;;   >= 100 => 成長到 8 MiB，對整段記憶體 memory.fill (timestamp - 100) 次後回傳空清單
    ;;             （模擬很慢的呼叫；測試時把 fuel 放到無上限，只留牆鐘期限與慢呼叫預算）
    ;;   其他   => 空清單
    (func (export "on-render") (param i32 f32 f32 f32 i32 i32 i64) (result i32)
      (local $n i64)
      (if (i64.eq (local.get 6) (i64.const 2))
        (then
          (drop (memory.grow (i32.const 1)))
          (i32.store (i32.const 32) (i32.const 4096))
          (i32.store (i32.const 36) (i32.const 600))
          (return (i32.const 32))))
      (if (i64.eq (local.get 6) (i64.const 3))
        (then
          (drop (memory.grow (i32.sub (i32.const 128) (memory.size))))
          (i32.store (i32.const 32) (i32.const 4096))
          (i32.store (i32.const 36) (i32.const 60000))
          (return (i32.const 32))))
      (if (i64.ge_u (local.get 6) (i64.const 100))
        (then
          (drop (memory.grow (i32.sub (i32.const 128) (memory.size))))
          (local.set $n (i64.sub (local.get 6) (i64.const 100)))
          (block $done
            (loop $fill
              (br_if $done (i64.eqz (local.get $n)))
              (memory.fill
                (i32.const 65536)
                (i32.const 0)
                (i32.sub (i32.mul (memory.size) (i32.const 65536)) (i32.const 65536)))
              (local.set $n (i64.sub (local.get $n) (i64.const 1)))
              (br $fill)))))
      (i32.store (i32.const 32) (i32.const 0))
      (i32.store (i32.const 36) (i32.const 0))
      (i32.const 32))
    (func (export "on-suspend"))
    (func (export "on-resume"))
  )
  (core instance $i (instantiate $m))
  (alias core export $i "memory" (core memory $mem))
  (alias core export $i "realloc" (core func $realloc))

  ;; ---- interface types ----
  (type $widget-size' (enum "small2x2" "medium4x2" "large4x4" "xlarge6x4" "narrow1x2" "short2x1" "tall2x4"))
  (export $widget-size "widget-size" (type $widget-size'))
  (type $theme-mode' (enum "light" "dark" "tinted" "high-contrast"))
  (export $theme-mode "theme-mode" (type $theme-mode'))
  (type $semantic-color' (enum "primary" "secondary" "accent" "success" "warning" "danger" "tertiary" "purple" "coral" "teal"
    "hue-sky" "hue-cyan" "hue-indigo" "hue-violet" "hue-pink" "hue-leaf" "hue-lime" "hue-bronze" "hue-graphite" "water"))
  (export $semantic-color "semantic-color" (type $semantic-color'))
  (type $align-mode' (enum "start" "center" "end" "stretch"))
  (export $align-mode "align-mode" (type $align-mode'))
  (type $justify-mode' (enum "start" "center" "end" "space-between"))
  (export $justify-mode "justify-mode" (type $justify-mode'))
  (type $style-props' (record
    (field "gap" f32) (field "padding" f32) (field "flex-grow" f32)
    (field "align" $align-mode) (field "justify" $justify-mode)
    (field "width-dip" (option f32)) (field "min-width-dip" (option f32))
    (field "max-width-dip" (option f32)) (field "flex-basis-zero" bool)))
  (export $style-props "style-props" (type $style-props'))
  (type $text-props' (record
    (field "content" string) (field "size" f32) (field "weight" u16)
    (field "color" $semantic-color) (field "tabular-nums" bool) (field "ellipsis" bool)))
  (export $text-props "text-props" (type $text-props'))
  (type $ring-props' (record
    (field "label" string) (field "ratio" f32) (field "value-text" string)
    (field "color" $semantic-color) (field "value-font-size" (option f32))
    (field "stroke-width" (option f32))))
  (export $ring-props "ring-props" (type $ring-props'))
  (type $clock-props' (record
    (field "hour" u8) (field "minute" u8) (field "second" u8)
    (field "show-seconds" bool) (field "minimal-face" bool)))
  (export $clock-props "clock-props" (type $clock-props'))
  (type $progress-props' (record
    (field "label" string) (field "ratio" f32) (field "value-text" string)
    (field "color" $semantic-color)))
  (export $progress-props "progress-props" (type $progress-props'))
  (type $range-bar-props' (record
    (field "start" f32) (field "end" f32) (field "marker" (option f32))
    (field "start-color" $semantic-color) (field "end-color" $semantic-color)))
  (export $range-bar-props "range-bar-props" (type $range-bar-props'))
  (type $sparkline-props' (record
    (field "primary" (list f32)) (field "secondary" (option (list f32)))
    (field "auto-scale" bool) (field "color" $semantic-color) (field "grid-lines" u8)))
  (export $sparkline-props "sparkline-props" (type $sparkline-props'))
  (type $button-props' (record
    (field "action-id" string) (field "label" string) (field "icon" (option string))
    (field "size-hint" (option f32))))
  (export $button-props "button-props" (type $button-props'))
  (type $image-props' (record (field "asset-id" string) (field "corner-radius" f32)))
  (export $image-props "image-props" (type $image-props'))
  (type $slider-props' (record
    (field "action-id" string) (field "ratio" f32) (field "color" $semantic-color)))
  (export $slider-props "slider-props" (type $slider-props'))
  (type $node-kind' (variant
    (case "vstack") (case "hstack") (case "grid" u8) (case "spacer")
    (case "text" $text-props) (case "ring-gauge" $ring-props) (case "arc-gauge" $ring-props)
    (case "analog-clock" $clock-props)
    (case "progress-bar" $progress-props) (case "range-bar" $range-bar-props)
    (case "divider" bool) (case "sparkline" $sparkline-props)
    (case "button" $button-props) (case "image" $image-props)
    (case "slider" $slider-props)))
  (export $node-kind "node-kind" (type $node-kind'))
  (type $ui-node' (record
    (field "id" u32) (field "parent" (option u32)) (field "kind" $node-kind)
    (field "style" $style-props) (field "accessible-label" (option string))))
  (export $ui-node "ui-node" (type $ui-node'))
  (type $frame-context' (record
    (field "size" $widget-size) (field "width-dip" f32) (field "height-dip" f32)
    (field "dpi-scale" f32) (field "theme" $theme-mode) (field "accent-rgba" u32)
    (field "timestamp-ms" u64)))
  (export $frame-context "frame-context" (type $frame-context'))
  (type $action-event' (record (field "action-id" string) (field "payload" (option string))))
  (export $action-event "action-event" (type $action-event'))

  ;; ---- interface telemetry ----
  (type $cpu-snapshot' (record
    (field "total-utility-pct" f32) (field "frequency-mhz" u32) (field "logical-cores" u16)))
  (export $cpu-snapshot "cpu-snapshot" (type $cpu-snapshot'))
  (type $memory-snapshot' (record
    (field "used-bytes" u64) (field "total-bytes" u64) (field "available-bytes" u64)
    (field "used-pct" f32)))
  (export $memory-snapshot "memory-snapshot" (type $memory-snapshot'))
  (type $network-snapshot' (record
    (field "interface-name" string) (field "is-connected" bool)
    (field "rx-bytes-per-sec" u64) (field "tx-bytes-per-sec" u64)
    (field "wifi-ssid" (option string)) (field "wifi-signal-pct" (option u8))
    (field "latency-ms" (option f32)) (field "local-ipv4" (option string))))
  (export $network-snapshot "network-snapshot" (type $network-snapshot'))
  (type $battery-snapshot' (record
    (field "percent" (option u8)) (field "ac-powered" bool) (field "battery-saver" bool)
    (field "remaining-secs" (option u32)) (field "designed-capacity-mwh" (option u32))
    (field "full-charged-capacity-mwh" (option u32)) (field "health-pct" (option u8))
    (field "cycle-count" (option u32))))
  (export $battery-snapshot "battery-snapshot" (type $battery-snapshot'))
  (type $disk-volume-snapshot' (record
    (field "mount" string) (field "used-bytes" u64) (field "total-bytes" u64)
    (field "free-bytes" u64) (field "used-pct" f32)))
  (export $disk-volume-snapshot "disk-volume-snapshot" (type $disk-volume-snapshot'))
  (type $disk-snapshot' (record (field "volumes" (list $disk-volume-snapshot))))
  (export $disk-snapshot "disk-snapshot" (type $disk-snapshot'))
  (type $audio-snapshot' (record (field "volume-pct" u8) (field "muted" bool)))
  (export $audio-snapshot "audio-snapshot" (type $audio-snapshot'))
  (type $system-snapshot' (record (field "uptime-secs" u64)))
  (export $system-snapshot "system-snapshot" (type $system-snapshot'))
  (type $wireless-device-kind' (enum "mouse" "keyboard" "headset" "gamepad" "other"))
  (export $wireless-device-kind "wireless-device-kind" (type $wireless-device-kind'))
  (type $battery-part' (record (field "percent" (option u8)) (field "charging" (option bool))))
  (export $battery-part "battery-part" (type $battery-part'))
  (type $wireless-device-battery' (record
    (field "name" string) (field "kind" $wireless-device-kind) (field "percent" u8)
    (field "charging" bool) (field "protocol" string)
    (field "left" (option $battery-part)) (field "right" (option $battery-part))
    (field "case" (option $battery-part)) (field "age-secs" (option u64))
    (field "charging-unknown" bool)))
  (export $wireless-device-battery "wireless-device-battery" (type $wireless-device-battery'))
  (type $gpu-snapshot' (record
    (field "utilization-pct" f32) (field "vram-used-bytes" u64)
    (field "vram-total-bytes" u64) (field "adapter-name" string)))
  (export $gpu-snapshot "gpu-snapshot" (type $gpu-snapshot'))
  (type $media-snapshot' (record
    (field "title" string) (field "artist" string) (field "album" string)
    (field "source-app" string) (field "is-playing" bool) (field "position-secs" u32)
    (field "duration-secs" u32)))
  (export $media-snapshot "media-snapshot" (type $media-snapshot'))
  (type $cpu-core-sample' (record (field "utility-pct" f32) (field "frequency-mhz" u32)))
  (export $cpu-core-sample "cpu-core-sample" (type $cpu-core-sample'))
  (type $cpu-cores-snapshot' (record (field "cores" (list $cpu-core-sample))))
  (export $cpu-cores-snapshot "cpu-cores-snapshot" (type $cpu-cores-snapshot'))
  (type $process-sample' (record
    (field "name" string) (field "instances" u16) (field "cpu-pct" f32)
    (field "memory-bytes" u64)))
  (export $process-sample "process-sample" (type $process-sample'))
  (type $process-snapshot' (record
    (field "top-cpu" (list $process-sample)) (field "top-memory" (list $process-sample))
    (field "process-count" u32) (field "thread-count" u32)))
  (export $process-snapshot "process-snapshot" (type $process-snapshot'))
  (type $disk-io-device' (record
    (field "name" string) (field "read-bytes-per-sec" u64)
    (field "write-bytes-per-sec" u64) (field "active-pct" f32)))
  (export $disk-io-device "disk-io-device" (type $disk-io-device'))
  (type $disk-io-snapshot' (record (field "devices" (list $disk-io-device))))
  (export $disk-io-snapshot "disk-io-snapshot" (type $disk-io-snapshot'))
  (type $gpu-engine-usage' (record (field "kind" string) (field "utilization-pct" f32)))
  (export $gpu-engine-usage "gpu-engine-usage" (type $gpu-engine-usage'))
  (type $gpu-detail-snapshot' (record
    (field "adapter-name" string) (field "engines" (list $gpu-engine-usage))
    (field "dedicated-used-bytes" u64) (field "dedicated-total-bytes" u64)
    (field "shared-used-bytes" u64) (field "shared-total-bytes" u64)
    (field "temperature-c" (option f32))))
  (export $gpu-detail-snapshot "gpu-detail-snapshot" (type $gpu-detail-snapshot'))
  (type $memory-detail-snapshot' (record
    (field "committed-bytes" u64) (field "commit-limit-bytes" u64)
    (field "cached-bytes" u64) (field "kernel-paged-bytes" u64)
    (field "kernel-nonpaged-bytes" u64)))
  (export $memory-detail-snapshot "memory-detail-snapshot" (type $memory-detail-snapshot'))
  (type $thermal-zone' (record (field "name" string) (field "celsius" f32)))
  (export $thermal-zone "thermal-zone" (type $thermal-zone'))
  (type $masked-telemetry-batch' (record
    (field "timestamp-ms" u64)
    (field "cpu" (option $cpu-snapshot))
    (field "memory" (option $memory-snapshot))
    (field "network" (option $network-snapshot))
    (field "battery" (option $battery-snapshot))
    (field "disk" (option $disk-snapshot))
    (field "audio" (option $audio-snapshot))
    (field "system" (option $system-snapshot))
    (field "wireless-devices" (option (list $wireless-device-battery)))
    (field "gpu" (option $gpu-snapshot))
    (field "media" (option $media-snapshot))
    (field "cpu-cores" (option $cpu-cores-snapshot))
    (field "processes" (option $process-snapshot))
    (field "disk-io" (option $disk-io-snapshot))
    (field "gpu-detail" (option $gpu-detail-snapshot))
    (field "memory-detail" (option $memory-detail-snapshot))
    (field "thermal-zones" (option (list $thermal-zone)))))
  (export $masked-telemetry-batch "masked-telemetry-batch" (type $masked-telemetry-batch'))

  ;; ---- world exports ----
  (type $config-fn (func (param "config-toml" string) (result (result (error string)))))
  (type $telemetry-fn (func (param "batch" $masked-telemetry-batch) (result bool)))
  (type $wakeup-fn (func (param "timestamp-ms" u64) (result bool)))
  (type $action-fn (func (param "event" $action-event) (result bool)))
  (type $render-fn (func (param "ctx" $frame-context) (result (list $ui-node))))
  (type $unit-fn (func))

  (func (export "on-init") (type $config-fn)
    (canon lift (core func $i "on-init") (memory $mem) (realloc $realloc)))
  (func (export "on-config-changed") (type $config-fn)
    (canon lift (core func $i "on-config-changed") (memory $mem) (realloc $realloc)))
  (func (export "on-telemetry") (type $telemetry-fn)
    (canon lift (core func $i "on-telemetry") (memory $mem) (realloc $realloc)))
  (func (export "on-wakeup") (type $wakeup-fn)
    (canon lift (core func $i "on-wakeup")))
  (func (export "on-action") (type $action-fn)
    (canon lift (core func $i "on-action") (memory $mem) (realloc $realloc)))
  (func (export "on-render") (type $render-fn)
    (canon lift (core func $i "on-render") (memory $mem) (realloc $realloc)))
  (func (export "on-suspend") (type $unit-fn)
    (canon lift (core func $i "on-suspend")))
  (func (export "on-resume") (type $unit-fn)
    (canon lift (core func $i "on-resume")))
)
