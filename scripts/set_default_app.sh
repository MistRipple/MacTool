#!/usr/bin/env bash
set -euo pipefail

MODE="${1:-all}"
TARGET_BUNDLE="dev.zipo.app"
if [[ "$MODE" == "restore" ]]; then
    TARGET_BUNDLE="com.apple.archiveutility"
fi

UTIS=(
    "public.zip-archive"
    "org.7-zip.7-zip-archive"
    "com.rarlab.rar-archive"
    "public.tar-archive"
    "org.gnu.gnu-zip-archive"
    "org.gnu.gnu-zip-tar-archive"
    "org.tukaani.xz-archive"
    "public.bzip2-archive"
    "com.facebook.zstd-archive"
)

python3 - "$TARGET_BUNDLE" "${UTIS[@]}" <<'PY'
import ctypes, sys

bundle_id = sys.argv[1]
utis = sys.argv[2:]

cf = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
cs = ctypes.CDLL("/System/Library/Frameworks/CoreServices.framework/CoreServices")

cf.CFStringCreateWithCString.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_uint32]
cf.CFStringCreateWithCString.restype = ctypes.c_void_p
cf.CFRelease.argtypes = [ctypes.c_void_p]

cs.LSSetDefaultRoleHandlerForContentType.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.c_void_p]
cs.LSSetDefaultRoleHandlerForContentType.restype = ctypes.c_int32

kCFStringEncodingUTF8 = 0x08000100
kLSRolesAll = 0xFFFFFFFF

b_cf = cf.CFStringCreateWithCString(None, bundle_id.encode("utf-8"), kCFStringEncodingUTF8)
for uti in utis:
    u_cf = cf.CFStringCreateWithCString(None, uti.encode("utf-8"), kCFStringEncodingUTF8)
    rc = cs.LSSetDefaultRoleHandlerForContentType(u_cf, kLSRolesAll, b_cf)
    print(f"{uti} -> {bundle_id} (rc={rc})")
    cf.CFRelease(u_cf)
cf.CFRelease(b_cf)
PY
