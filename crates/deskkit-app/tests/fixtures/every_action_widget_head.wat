;; 盡可能對宿主提出要求的測試元件之前半段（介面型別與 world 匯出沿用 deskkit-runtime 的
;; `limits_widget.wat` 從 ";; ---- interface types ----" 起的後半段，由測試以字串串接；只供測試）。
;;
;; on-init、on-config-changed、on-telemetry、on-wakeup、on-action 每次都會：
;;   kv-set("k", "v")、http-fetch、notify、schedule-notification、cancel-all-notifications，
;;   並依序送出下一個宿主動作，直到宿主不再接受（單次回呼上限）。
;; 兩個以 @ 包住的位置由測試填入：COUNT 為清單長度，DATA 為清單（位址 512 起每項 (ptr, len)；ptr = 0 代表 clipboard-write-text）。
(component
  (import "deskkit:widget/host-api@0.6.0" (instance $host
    (type $req' (record
      (field "method" string) (field "url" string) (field "headers" (list (tuple string string)))))
    (export "http-request" (type $req (eq $req')))
    (type $res' (record (field "status" u16) (field "body" (list u8))))
    (export "http-response" (type $res (eq $res')))
    (export "kv-set" (func (param "key" string) (param "value" string) (result (result (error string)))))
    (export "http-fetch" (func (param "req" $req) (result (result $res (error string)))))
    (export "open-uri" (func (param "uri" string) (result (result (error string)))))
    (export "clipboard-write-text" (func (param "text" string) (result (result (error string)))))
  ))
  (import "deskkit:widget/notifications@0.6.0" (instance $notes
    (type $urgency' (enum "passive" "normal" "time-sensitive"))
    (export "urgency" (type $urgency (eq $urgency')))
    (type $click' (enum "none" "reveal-widget" "open-settings"))
    (export "click-action" (type $click (eq $click')))
    (type $note' (record
      (field "title" string) (field "body" string) (field "urgency" $urgency)
      (field "on-click" $click) (field "expires-after-secs" (option u32))))
    (export "notification" (type $note (eq $note')))
    (type $error' (enum "permission-denied" "invalid" "rate-limited" "quota-exceeded"))
    (export "notify-error" (type $error (eq $error')))
    (export "notify" (func (param "n" $note) (result (result (error $error)))))
    (export "schedule-notification"
      (func (param "id" string) (param "at-ms" u64) (param "n" $note) (result (result (error $error)))))
    (export "cancel-all-notifications" (func))
  ))
  (alias export $host "kv-set" (func $kv-set))
  (alias export $host "http-fetch" (func $http-fetch))
  (alias export $host "open-uri" (func $open-uri))
  (alias export $host "clipboard-write-text" (func $clipboard))
  (alias export $notes "notify" (func $notify))
  (alias export $notes "schedule-notification" (func $schedule))
  (alias export $notes "cancel-all-notifications" (func $cancel-all))

  (core module $memmod
    (memory (export "memory") 2)
    (global $bump (mut i32) (i32.const 65536))
    ;; 每次回呼結束時收回參數與錯誤文字用掉的記憶體
    (func (export "reset") (global.set $bump (i32.const 65536)))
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
  )
  (core instance $mi (instantiate $memmod))
  (alias core export $mi "memory" (core memory $mem))
  (alias core export $mi "realloc" (core func $realloc))
  (core func $kv-set-low (canon lower (func $kv-set) (memory $mem) (realloc $realloc)))
  (core func $http-low (canon lower (func $http-fetch) (memory $mem) (realloc $realloc)))
  (core func $open-uri-low (canon lower (func $open-uri) (memory $mem) (realloc $realloc)))
  (core func $clipboard-low (canon lower (func $clipboard) (memory $mem) (realloc $realloc)))
  (core func $notify-low (canon lower (func $notify) (memory $mem) (realloc $realloc)))
  (core func $schedule-low (canon lower (func $schedule) (memory $mem) (realloc $realloc)))
  (core func $cancel-all-low (canon lower (func $cancel-all)))

  (core module $m
    (import "env" "memory" (memory 2))
    (import "env" "reset" (func $reset))
    (import "host" "kv-set" (func $kv_set (param i32 i32 i32 i32 i32)))
    ;; (method, url, headers 各為 ptr, len；回傳區位址)
    (import "host" "http-fetch" (func $http (param i32 i32 i32 i32 i32 i32 i32)))
    (import "host" "open-uri" (func $open_uri (param i32 i32 i32)))
    (import "host" "clipboard" (func $clipboard (param i32 i32 i32)))
    ;; (title, body 各為 ptr, len；urgency；on-click；option 的有無與值；回傳區位址)
    (import "host" "notify" (func $notify (param i32 i32 i32 i32 i32 i32 i32 i32 i32)))
    (import "host" "schedule"
      (func $schedule (param i32 i32 i64 i32 i32 i32 i32 i32 i32 i32 i32 i32)))
    (import "host" "cancel-all" (func $cancel_all))
    (data (i32.const 64) "k")
    (data (i32.const 68) "v")
    (data (i32.const 72) "GET")
    (data (i32.const 80) "https://example.com/")
    (data (i32.const 112) "title")
@DATA@
    ;; 清單中下一個要送出的位置
    (global $next (mut i32) (i32.const 0))

    (func $emit
      (local $entry i32)
      (call $kv_set (i32.const 64) (i32.const 1) (i32.const 68) (i32.const 1) (i32.const 256))
      (call $http (i32.const 72) (i32.const 3) (i32.const 80) (i32.const 20)
        (i32.const 0) (i32.const 0) (i32.const 256))
      (call $notify (i32.const 112) (i32.const 5) (i32.const 112) (i32.const 5)
        (i32.const 1) (i32.const 1) (i32.const 0) (i32.const 0) (i32.const 256))
      (call $schedule (i32.const 64) (i32.const 1) (i64.const 4102444800000)
        (i32.const 112) (i32.const 5) (i32.const 112) (i32.const 5)
        (i32.const 1) (i32.const 1) (i32.const 0) (i32.const 0) (i32.const 256))
      (call $cancel_all)
      (block $done
        (loop $again
          (local.set $entry
            (i32.add (i32.const 512) (i32.mul (global.get $next) (i32.const 8))))
          (if (i32.eqz (i32.load (local.get $entry)))
            (then (call $clipboard (i32.const 64) (i32.const 1) (i32.const 256)))
            (else (call $open_uri
              (i32.load (local.get $entry)) (i32.load offset=4 (local.get $entry)) (i32.const 256))))
          ;; 判別值 1：宿主不再接受，下一次回呼從同一項繼續
          (br_if $done (i32.load8_u (i32.const 256)))
          (global.set $next
            (i32.rem_u (i32.add (global.get $next) (i32.const 1)) (i32.const @COUNT@)))
          (br $again)))
      (call $reset))

    (func (export "on-init") (param i32 i32) (result i32)
      (call $emit)
      (i32.store8 (i32.const 16) (i32.const 0))
      (i32.const 16))
    (func (export "on-config-changed") (param i32 i32) (result i32)
      (call $emit)
      (i32.store8 (i32.const 16) (i32.const 0))
      (i32.const 16))
    (func (export "on-telemetry") (param i32) (result i32)
      (call $emit)
      (i32.const 1))
    (func (export "on-wakeup") (param i64) (result i32)
      (call $emit)
      (i32.const 1))
    (func (export "on-action") (param i32 i32 i32 i32 i32) (result i32)
      (call $emit)
      (i32.const 1))
    (func (export "on-render") (param i32 f32 f32 f32 i32 i32 i64) (result i32)
      (i32.store (i32.const 32) (i32.const 0))
      (i32.store (i32.const 36) (i32.const 0))
      (i32.const 32))
    (func (export "on-suspend"))
    (func (export "on-resume"))
  )
  (core instance $i (instantiate $m
    (with "env" (instance $mi))
    (with "host" (instance
      (export "kv-set" (func $kv-set-low))
      (export "http-fetch" (func $http-low))
      (export "open-uri" (func $open-uri-low))
      (export "clipboard" (func $clipboard-low))
      (export "notify" (func $notify-low))
      (export "schedule" (func $schedule-low))
      (export "cancel-all" (func $cancel-all-low))))))

