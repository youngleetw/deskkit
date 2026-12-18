;; 呼叫宿主介面（host-api）的測試元件之前半段：宿主介面匯入、共用記憶體與核心模組。
;; 介面型別與 world 匯出沿用 `limits_widget.wat` 從 ";; ---- interface types ----" 起的後半段，
;; 由 deskkit-runtime 單元測試以字串串接成完整元件（只供測試，不是小工具範本）。
;;
;;   on-wakeup(n) => 呼叫 kv-set("k", "v") n 次，回傳 true
;;   on-action    => 呼叫 open-uri("https://example.com/") 與 clipboard-write-text("x") 各 8 次
(component
  (import "deskkit:widget/host-api@0.3.0" (instance $host
    (export "kv-set" (func (param "key" string) (param "value" string) (result (result (error string)))))
    (export "open-uri" (func (param "uri" string) (result (result (error string)))))
    (export "clipboard-write-text" (func (param "text" string) (result (result (error string)))))
  ))
  (alias export $host "kv-set" (func $kv-set))
  (alias export $host "open-uri" (func $open-uri))
  (alias export $host "clipboard-write-text" (func $clipboard-write-text))

  ;; 記憶體與 realloc 放在獨立模組：宿主函式降轉（canon lower）需要先有記憶體
  (core module $memmod
    (memory (export "memory") 1)
    (global $bump (mut i32) (i32.const 4096))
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
  (core func $kv-set-lowered (canon lower (func $kv-set) (memory $mem) (realloc $realloc)))
  (core func $open-uri-lowered (canon lower (func $open-uri) (memory $mem) (realloc $realloc)))
  (core func $clipboard-lowered
    (canon lower (func $clipboard-write-text) (memory $mem) (realloc $realloc)))

  (core module $m
    (import "env" "memory" (memory 1))
    ;; (key ptr, key len, value ptr, value len, 回傳區位址)
    (import "host" "kv-set" (func $kv_set (param i32 i32 i32 i32 i32)))
    ;; (字串 ptr, 字串 len, 回傳區位址)
    (import "host" "open-uri" (func $open_uri (param i32 i32 i32)))
    (import "host" "clipboard" (func $clipboard (param i32 i32 i32)))
    (data (i32.const 64) "k")
    (data (i32.const 68) "v")
    (data (i32.const 128) "https://example.com/")
    (data (i32.const 160) "x")

    ;; result<_, string>：位址 16 起的判別值為 0（ok）
    (func (export "on-init") (param i32 i32) (result i32)
      (i32.store8 (i32.const 16) (i32.const 0))
      (i32.const 16))
    (func (export "on-config-changed") (param i32 i32) (result i32)
      (i32.store8 (i32.const 16) (i32.const 0))
      (i32.const 16))
    (func (export "on-telemetry") (param i32) (result i32)
      (i32.const 1))
    (func (export "on-wakeup") (param $t i64) (result i32)
      (local $n i64)
      (block $done
        (loop $again
          (br_if $done (i64.ge_u (local.get $n) (local.get $t)))
          (call $kv_set (i32.const 64) (i32.const 1) (i32.const 68) (i32.const 1) (i32.const 256))
          (local.set $n (i64.add (local.get $n) (i64.const 1)))
          (br $again)))
      (i32.const 1))
    (func (export "on-action") (param i32 i32 i32 i32 i32) (result i32)
      (local $i i32)
      (block $done
        (loop $again
          (br_if $done (i32.ge_u (local.get $i) (i32.const 8)))
          (call $open_uri (i32.const 128) (i32.const 20) (i32.const 256))
          (call $clipboard (i32.const 160) (i32.const 1) (i32.const 256))
          (local.set $i (i32.add (local.get $i) (i32.const 1)))
          (br $again)))
      (i32.const 0))
    ;; list<ui-node>：位址 32 起為 (ptr = 0, len = 0)
    (func (export "on-render") (param i32 f32 f32 f32 i32 i32 i64) (result i32)
      (i32.store (i32.const 32) (i32.const 0))
      (i32.store (i32.const 36) (i32.const 0))
      (i32.const 32))
    (func (export "on-suspend"))
    (func (export "on-resume"))
  )
  (core instance $i (instantiate $m
    (with "env" (instance (export "memory" (memory $mem))))
    (with "host" (instance
      (export "kv-set" (func $kv-set-lowered))
      (export "open-uri" (func $open-uri-lowered))
      (export "clipboard" (func $clipboard-lowered))))))

