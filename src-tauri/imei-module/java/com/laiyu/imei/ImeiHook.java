package com.laiyu.imei;

import android.os.Binder;
import android.os.IBinder;
import android.os.IInterface;
import android.os.Parcel;
import android.os.RemoteException;
import android.telephony.SubscriptionManager;

import android.os.Parcelable;

import java.io.FileDescriptor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/**
 * Binder-level IMEI interception, loaded by the Zygisk native module
 * into selected processes (Settings, phone, SystemUI, dialer, ...).
 *
 * Why binder level: Settings -> About phone reads the IMEI through
 * TelephonyManager.getImei(slot) / getPrimaryImei(), which crosses
 * binder to com.android.phone (IPhoneSubInfo "iphonesubinfo" and
 * ITelephony "phone" services). The stock emulator modem hardcodes
 * its IMEI and ignores persist.radio.imei, so the only layer that can
 * present each phone's own custom IMEI without patching the modem,
 * framework, or TeleServices APK is the binder reply itself.
 *
 * Installation point, pass-through except for the IMEI / MEID /
 * line-1-number / active-subscription transaction codes:
 *  1. In com.android.phone: re-publish wrapped binders for
 *     "iphonesubinfo", "phone" and "isub" via
 *     ServiceManager.addService, so every client (Settings,
 *     privileged apps, `service call`) sees the custom value.
 *     beta.147 adds "isub": with no SIM there is no active
 *     subscription, and Settings' phone-number controller returns
 *     "Unknown" without calling any line-1 method when the active
 *     list is empty — so an empty/null active-subscription reply is
 *     answered with one synthesized slot-0 subscription carrying
 *     the custom number (a real SIM's reply passes through
 *     untouched). SIM state / service state are not faked.
 *  2. In client processes: replace the ServiceManager.sCache entries
 *     with wrapped binders, covering clients that cached the original
 *     binder before (1) happened and the case where re-publishing is
 *     refused by SELinux.
 *
 * Transaction codes are discovered at runtime from the AIDL Stub
 * TRANSACTION_* fields and classified by method name (ImeiLogic), so
 * no Android-version-specific code table is baked in. The custom
 * values come via JNI from the native side, which fetches them from
 * the root companion (identity.txt in the module dir, else the
 * persist.radio.* properties read as root) and caches them with a
 * throttled refresh — com.android.phone cannot read persist.radio.*
 * itself (SELinux property context; beta.143 pass-through), so
 * changing the identity in LaiyuPhone still takes effect without
 * reinstalling the module; only installing or updating the module
 * itself needs a reboot (Zygisk injection).
 *
 * Everything is fail-open: any reflection/binder failure logs and
 * leaves the stock behaviour untouched.
 */
public final class ImeiHook {

    private static final String[] SERVICES = {"iphonesubinfo", "phone", "isub"};
    private static final String[] STUB_CLASSES = {
            "com.android.internal.telephony.IPhoneSubInfo$Stub",
            "com.android.internal.telephony.ITelephony$Stub",
            "com.android.internal.telephony.ISub$Stub",
    };
    private static final String[] DESCRIPTORS = {
            "com.android.internal.telephony.IPhoneSubInfo",
            "com.android.internal.telephony.ITelephony",
            "com.android.internal.telephony.ISub",
    };

    private static int serviceIndex(String service) {
        for (int i = 0; i < SERVICES.length; i++) {
            if (SERVICES[i].equals(service)) {
                return i;
            }
        }
        return 1;
    }

    private static String processName = "";
    // beta.144: log the first rewrite/pass-through AND every change
    // of (service, slot, stock, custom, reason) after it. The old
    // once-only flags hid the recovery: after 应用身份 fixed the
    // value, imei.log still showed only the boot-time pass-through.
    private static String lastOutcomeSig = "";

    /**
     * beta.148: true while the synthesized slot-0 subscription is
     * the one clients see (an empty original active-subscription
     * reply was observed and synthesized); false once a real
     * subscription reply is observed. Gates filling phone-number
     * exception replies: Settings asks getLine1NumberForDisplay
     * for the synthesized subId, the real service throws for the
     * unknown subId, and the exception parcel must become the
     * custom number — but a real SIM's exception passes through.
     */
    private static volatile boolean synthesizedActive = false;

    /**
     * beta.146: the code map keeps the AIDL method name, not just
     * {action, argKind}. beta.145 logs named only service+slot, so a
     * correct getLine1Number rewrite to the phone tail read like an
     * IMEI rewrite, while the real IMEI path passed through with a
     * garbage slot and no method to blame.
     */
    static final class MethodInfo {
        final String method;
        final int action;
        final int argKind;

        MethodInfo(String method, int action, int argKind) {
            this.method = method;
            this.action = action;
            this.argKind = argKind;
        }
    }

    static final class SlotResult {
        final int slot;
        final String note;
        /** Raw first int argument (slot or subId), beta.147: the
         *  isub subscription-addressed decision needs the subId
         *  itself, which does not resolve to a slot with no SIM. */
        final int raw;
        final boolean plausible;

        SlotResult(int slot, String note) {
            this(slot, note, 0, true);
        }

        SlotResult(int slot, String note, int raw, boolean plausible) {
            this.slot = slot;
            this.note = note;
            this.raw = raw;
            this.plausible = plausible;
        }
    }

    /** service name -> (transaction code -> classified method) */
    private static final Map<String, Map<Integer, MethodInfo>> CODE_MAPS =
            new HashMap<String, Map<Integer, MethodInfo>>();

    private ImeiHook() {
    }

    // Implemented in the Zygisk native library (registered via JNI).
    public static native String nativeGetProp(String key);

    public static native void nativeLog(String message);

    private static void log(String message) {
        try {
            nativeLog(message);
        } catch (Throwable ignored) {
            // Native lib not registered (host tests): stay silent.
        }
    }

    /** Entry point called from native postAppSpecialize. */
    public static void init(String proc) {
        processName = proc == null ? "" : proc;
        // beta.145: phone-process only. Client-side sCache wrapping
        // crash-looped Settings (beta.144); the re-published binder
        // from com.android.phone serves all clients. Fail open:
        // any other process is left completely untouched.
        if (!"com.android.phone".equals(processName)) {
            return;
        }
        try {
            Thread t = new Thread(new Runnable() {
                @Override
                public void run() {
                    installLoop();
                }
            }, "laiyu-imei");
            t.setDaemon(true);
            t.start();
        } catch (Throwable e) {
            log("init failed in " + processName + ": " + e);
        }
    }

    /**
     * The telephony services may not be published yet when this
     * process starts (early boot), so poll until both are wrapped.
     * Settings/phone get a long window; other processes a shorter
     * one. The thread exits as soon as installation completes.
     */
    private static void installLoop() {
        boolean important = processName.equals("com.android.phone")
                || processName.equals("com.android.settings")
                || processName.equals("com.android.systemui");
        long deadline = System.currentTimeMillis()
                + (important ? 10 * 60 * 1000L : 2 * 60 * 1000L);
        boolean[] done = new boolean[SERVICES.length];
        while (System.currentTimeMillis() < deadline) {
            boolean all = true;
            for (int i = 0; i < SERVICES.length; i++) {
                if (!done[i]) {
                    done[i] = installOne(SERVICES[i]);
                }
                all &= done[i];
            }
            if (all) {
                log("installed in " + processName);
                return;
            }
            try {
                Thread.sleep(1000L);
            } catch (InterruptedException e) {
                return;
            }
        }
        StringBuilder state = new StringBuilder();
        for (int i = 0; i < SERVICES.length; i++) {
            state.append(' ').append(SERVICES[i]).append('=').append(done[i]);
        }
        log("install timed out in " + processName + state);
    }

    private static boolean installOne(String service) {
        try {
            IBinder real = serviceManagerGet(service);
            if (real == null) {
                return false; // not published yet
            }
            if (real instanceof WrapperBinder) {
                return true; // server-side wrapper already in place
            }
            WrapperBinder wrapper = new WrapperBinder(real, service);
            if (processName.equals("com.android.phone")) {
                // Server side: re-publish so all clients get the
                // wrapper. Fall through to the cache wrap as well so
                // this process's own TelephonyManager calls are
                // covered even if addService is refused.
                boolean published = serviceManagerAdd(service, wrapper);
                log("phone: republish " + service + " -> " + published);
                cachePut(service, wrapper);
                return true;
            }
            return cachePut(service, wrapper);
        } catch (Throwable e) {
            log("installOne " + service + " failed in " + processName + ": " + e);
            return false;
        }
    }

    // ---- ServiceManager reflection (hidden API; platform processes
    // ---- such as Settings/phone are exempt from hidden-API blocks,
    // ---- other processes fail open) ----

    private static Class<?> serviceManagerClass() throws Exception {
        return Class.forName("android.os.ServiceManager");
    }

    private static IBinder serviceManagerGet(String name) throws Exception {
        Method m = serviceManagerClass().getMethod("getService", String.class);
        return (IBinder) m.invoke(null, name);
    }

    private static boolean serviceManagerAdd(String name, IBinder binder) {
        try {
            Method m = serviceManagerClass().getMethod(
                    "addService", String.class, IBinder.class);
            m.invoke(null, name, binder);
            return true;
        } catch (Throwable e1) {
            try {
                Method m = serviceManagerClass().getMethod("addService",
                        String.class, IBinder.class, boolean.class, int.class);
                m.invoke(null, name, binder, false, 0);
                return true;
            } catch (Throwable e2) {
                log("addService " + name + " refused: " + e2);
                return false;
            }
        }
    }

    @SuppressWarnings("unchecked")
    private static boolean cachePut(String name, IBinder binder) {
        try {
            Field f = serviceManagerClass().getDeclaredField("sCache");
            f.setAccessible(true);
            Map<String, IBinder> cache = (Map<String, IBinder>) f.get(null);
            synchronized (cache) {
                cache.put(name, binder);
            }
            return true;
        } catch (Throwable e) {
            log("sCache put " + name + " failed in " + processName + ": " + e);
            return false;
        }
    }

    // ---- Transaction-code discovery ----

    private static Map<Integer, MethodInfo> codeMap(String service) {
        synchronized (CODE_MAPS) {
            Map<Integer, MethodInfo> map = CODE_MAPS.get(service);
            if (map != null) {
                return map;
            }
            map = new HashMap<Integer, MethodInfo>();
            String stubName = STUB_CLASSES[serviceIndex(service)];
            try {
                Class<?> stub = Class.forName(stubName);
                StringBuilder names = new StringBuilder();
                StringBuilder numberNames = new StringBuilder();
                for (Field f : stub.getDeclaredFields()) {
                    String name = f.getName();
                    if (!name.startsWith("TRANSACTION_")) {
                        continue;
                    }
                    String method = name.substring("TRANSACTION_".length());
                    // beta.147: isub uses exact-name classification;
                    // its wide surface must not be name-matched.
                    int action = service.equals("isub")
                            ? ImeiLogic.classifyIsubMethod(method)
                            : ImeiLogic.classifyMethod(method);
                    // beta.149: enumerate every number-ish AIDL
                    // method this Android actually has, classified
                    // or not, so a missed variant names itself in
                    // the log instead of staying invisible.
                    if (ImeiLogic.isNumberMethodName(method)) {
                        if (numberNames.length() > 0) {
                            numberNames.append(',');
                        }
                        numberNames.append(method).append(':')
                                .append(action == ImeiLogic.ACTION_PHONE
                                        ? "phone" : "none");
                    }
                    if (action == ImeiLogic.ACTION_NONE) {
                        continue;
                    }
                    f.setAccessible(true);
                    int code = f.getInt(null);
                    map.put(code, new MethodInfo(method, action,
                            ImeiLogic.argKind(method)));
                    if (names.length() > 0) {
                        names.append(',');
                    }
                    names.append(method);
                }
                log("codeMap " + service + " entries=" + map.size()
                        + " methods=" + names + " in " + processName);
                log("codeMapNumberMethods " + service + " "
                        + numberNames + " in " + processName);
            } catch (Throwable e) {
                log("codeMap " + service + " failed in " + processName + ": " + e);
            }
            CODE_MAPS.put(service, map);
            return map;
        }
    }

    /**
     * beta.146: parse the request parcel with the platform's own
     * enforceInterface() instead of hand-reading int+String. The
     * interface token is not int+String on current Android (strict
     * mode, work source, 'SYST' magic, descriptor); the hand parse
     * landed on the magic and produced slot=1398362964, which then
     * passed through as slot-no-value and About phone kept the
     * stock IMEI. Fallbacks, in order: scan for the descriptor
     * string at small int offsets; skip a leading String argument
     * (String-first signature variants) when the first int is
     * implausible; validate slot/sub and fall back to slot 0 with
     * the reason named, never pass garbage through.
     */
    private static SlotResult resolveSlot(String service, MethodInfo info,
                                          Parcel data) {
        if (info.argKind == ImeiLogic.ARG_NONE || data == null) {
            return new SlotResult(0, "none");
        }
        String descriptor = DESCRIPTORS[serviceIndex(service)];
        Parcel copy = Parcel.obtain();
        try {
            copy.appendFrom(data, 0, data.dataSize());
            if (!skipInterfaceToken(copy, descriptor)) {
                return new SlotResult(0, "token-parse-fallback");
            }
            int argsStart = copy.dataPosition();
            SlotResult direct = readSlotArg(info, copy);
            if (direct != null && direct.plausible) {
                return direct;
            }
            // String-first variant: callingPackage before the int.
            copy.setDataPosition(argsStart);
            try {
                copy.readString();
            } catch (Throwable ignored) {
                return new SlotResult(0, "slot-parse-fallback",
                        direct == null ? 0 : direct.raw, false);
            }
            SlotResult skipped = readSlotArg(info, copy);
            if (skipped != null && skipped.plausible) {
                return new SlotResult(skipped.slot,
                        skipped.note + "+string-first",
                        skipped.raw, true);
            }
            // Keep the first int read as raw (beta.147): for
            // getActiveSubscriptionInfo(subId=1) with no SIM the
            // subId resolves to no slot, but the raw value is
            // exactly what the synthesize decision needs.
            return new SlotResult(0, info.argKind == ImeiLogic.ARG_SUB
                    ? "sub-fallback" : "slot-parse-fallback",
                    direct == null ? 0 : direct.raw, false);
        } catch (Throwable e) {
            return new SlotResult(0, "slot-parse-fallback");
        } finally {
            copy.recycle();
        }
    }

    /** Position copy just past the interface token; false if unknown. */
    private static boolean skipInterfaceToken(Parcel copy, String descriptor) {
        copy.setDataPosition(0);
        try {
            copy.enforceInterface(descriptor);
            return true;
        } catch (Throwable ignored) {
            // Fall through to the descriptor scan.
        }
        for (int offset = 0; offset <= 16; offset += 4) {
            try {
                copy.setDataPosition(offset);
                if (descriptor.equals(copy.readString())) {
                    return true;
                }
            } catch (Throwable ignored) {
                // Keep scanning.
            }
        }
        return false;
    }

    /**
     * Read one int argument at the current position and resolve it.
     * Null only when no int could be read at all; an implausible
     * value returns plausible=false with the raw value kept, so the
     * caller can retry another layout and still fall back with the
     * raw argument in hand (beta.147 isub subId).
     */
    private static SlotResult readSlotArg(MethodInfo info, Parcel copy) {
        int value;
        try {
            value = copy.readInt();
        } catch (Throwable e) {
            return null;
        }
        int subSlot = -1;
        if (info.argKind == ImeiLogic.ARG_SUB) {
            try {
                subSlot = SubscriptionManager.getSlotIndex(value);
            } catch (Throwable ignored) {
                subSlot = -1;
            }
        }
        boolean plausible =
                ImeiLogic.plausibleRaw(info.argKind, value, subSlot);
        return new SlotResult(
                ImeiLogic.validateSlot(info.argKind, value, subSlot),
                ImeiLogic.slotNote(info.argKind, value, subSlot),
                value, plausible);
    }

    private static String prop(String key) {
        try {
            String v = nativeGetProp(key);
            return v == null ? "" : v.trim();
        } catch (Throwable e) {
            return "";
        }
    }

    /** Rewrite a reply parcel in place when a custom value applies. */
    private static void maybeRewrite(String service, MethodInfo info,
                                     Parcel data, Parcel reply) {
        if (info.action == ImeiLogic.ACTION_SUB_LIST
                || info.action == ImeiLogic.ACTION_SUB_INFO) {
            maybeSynthesizeSubscription(service, info, data, reply);
            return;
        }
        if (info.action == ImeiLogic.ACTION_SLOT_INDEX) {
            maybeFillSlotIndex(service, info, data, reply);
            return;
        }
        try {
            reply.setDataPosition(0);
            int exception = reply.readInt();
            if (exception != 0) {
                // beta.148: a phone-number exception for the
                // synthesized subId becomes the custom number;
                // every other exception passes through untouched.
                if (info.action == ImeiLogic.ACTION_PHONE) {
                    String phone = prop("gsm.sim.phone_number");
                    String reason = ImeiLogic.phoneExceptionReason(
                            synthesizedActive, phone);
                    SlotResult slotResult = resolveSlot(service, info, data);
                    boolean fillExc = ImeiLogic.shouldFillPhoneException(
                            synthesizedActive, phone);
                    // beta.149: log EVERY number-method call.
                    log((fillExc ? "rewrite " : "pass-through ")
                            + service + " method=" + info.method
                            + " field=phone slot=" + slotResult.slot
                            + " subId=" + slotResult.raw
                            + " stock=exception result="
                            + (fillExc ? ImeiLogic.mask(phone)
                                    : "exception")
                            + " custom=" + ImeiLogic.mask(phone)
                            + " synthesizedActive=" + synthesizedActive
                            + " reason=" + reason
                            + " slotNote=" + slotResult.note
                            + " in " + processName);
                    if (ImeiLogic.shouldFillPhoneException(
                            synthesizedActive, phone)) {
                        reply.setDataSize(0);
                        reply.setDataPosition(0);
                        reply.writeNoException();
                        reply.writeString(phone);
                        reply.setDataPosition(0);
                        return;
                    }
                }
                reply.setDataPosition(0);
                return; // error reply: pass through untouched
            }
            String original = reply.readString();
            SlotResult slotResult = resolveSlot(service, info, data);
            int slot = slotResult.slot;
            // Values come from nativeGetProp, which (beta.144) serves
            // the root companion's identity.txt/property read from a
            // cache — com.android.phone itself cannot read
            // persist.radio.* (SELinux property context), which is
            // why beta.143 passed through with an empty custom value
            // even though the property was set.
            String imei = prop("persist.radio.imei");
            String imei2 = prop("persist.radio.imei2");
            String meid = prop("persist.radio.meid");
            String phone = prop("gsm.sim.phone_number");
            String replacement = ImeiLogic.replacement(
                    info.action, slot, original, imei, imei2, meid, phone);
            // beta.149: a real SIM's non-empty number passes
            // through; fill only empty/null stock or while the
            // synthesized subscription is active.
            if (info.action == ImeiLogic.ACTION_PHONE
                    && !ImeiLogic.shouldFillPhone(original,
                            synthesizedActive, phone)) {
                replacement = null;
            }
            String custom = ImeiLogic.customValue(
                    info.action, slot, imei, imei2, meid, phone);
            boolean rewrite = replacement != null
                    && !replacement.equals(original);
            String reason = info.action == ImeiLogic.ACTION_PHONE
                    ? ImeiLogic.phoneFillReason(original,
                            synthesizedActive, phone)
                    : (rewrite ? "ok"
                    : (replacement != null ? "same-as-stock"
                    : ImeiLogic.rejectionReason(info.action, slot,
                            original, imei, imei2, meid, phone)));
            String field = ImeiLogic.fieldName(info.action, slot);
            String sig = service + "|" + info.method + "|" + info.action
                    + "|" + field + "|" + slot + "|"
                    + ImeiLogic.mask(original) + "|"
                    + ImeiLogic.mask(custom) + "|" + reason + "|"
                    + slotResult.note;
            // beta.149: log EVERY number-method call (service,
            // method, subId, masked stock/result, reason); other
            // fields keep change-only logging.
            if (info.action == ImeiLogic.ACTION_PHONE
                    || !sig.equals(lastOutcomeSig)) {
                lastOutcomeSig = sig;
                log((rewrite ? "rewrite " : "pass-through ") + service
                        + " method=" + info.method
                        + " field=" + field
                        + " slot=" + slot
                        + " subId=" + slotResult.raw
                        + " stock=" + ImeiLogic.mask(original)
                        + " result=" + ImeiLogic.mask(
                                rewrite ? replacement : original)
                        + " custom=" + ImeiLogic.mask(custom)
                        + " synthesizedActive=" + synthesizedActive
                        + " reason=" + reason
                        + " slotNote=" + slotResult.note
                        + " in " + processName);
            }
            if (!rewrite) {
                reply.setDataPosition(0);
                return;
            }
            reply.setDataSize(0);
            reply.setDataPosition(0);
            reply.writeNoException();
            reply.writeString(replacement);
            reply.setDataPosition(0);
        } catch (Throwable e) {
            try {
                reply.setDataPosition(0);
            } catch (Throwable ignored) {
            }
            log("rewrite failed in " + processName + ": " + e);
        }
    }

    /**
     * beta.147: answer an empty/null active-subscription reply with
     * one synthesized slot-0 subscription carrying the custom phone
     * number. A non-empty original (real SIM) passes through
     * untouched; SIM/service state are not faked. The synthesized
     * SubscriptionInfo is fully built before the reply parcel is
     * touched, so any reflection failure leaves the original reply
     * intact (fail-open).
     *
     * Reply shapes (AIDL Stub): writeNoException, then for the list
     * writeTypedList (int count, -1 = null, then typed objects);
     * for a single info writeTypedObject (int 0 = null, 1 + object).
     * Peeking that first int tells empty from non-empty without
     * unmarshalling the original.
     */
    private static void maybeSynthesizeSubscription(String service,
            MethodInfo info, Parcel data, Parcel reply) {
        try {
            reply.setDataPosition(0);
            int exception = reply.readInt();
            if (exception != 0) {
                reply.setDataPosition(0);
                return; // error reply: pass through untouched
            }
            int marker = reply.readInt();
            boolean originalEmpty = info.action == ImeiLogic.ACTION_SUB_LIST
                    ? marker <= 0 : marker == 0;
            SlotResult slotResult = resolveSlot(service, info, data);
            String phone = prop("gsm.sim.phone_number");
            boolean synthesize;
            String reason;
            if (info.action == ImeiLogic.ACTION_SUB_LIST) {
                synthesize = ImeiLogic.shouldSynthesizeSubscription(
                        originalEmpty, phone);
                reason = ImeiLogic.synthesizeReason(originalEmpty, phone);
            } else if (info.argKind == ImeiLogic.ARG_SLOT) {
                synthesize = ImeiLogic.shouldSynthesizeForSlot(
                        slotResult.raw, originalEmpty, phone);
                reason = synthesize || !originalEmpty
                        || !ImeiLogic.isValidPhoneNumber(phone)
                        ? ImeiLogic.synthesizeReason(originalEmpty, phone)
                        : "pass-through-slot-not-zero";
            } else {
                synthesize = ImeiLogic.shouldSynthesizeForSubId(
                        slotResult.raw, originalEmpty, phone);
                reason = synthesize || !originalEmpty
                        || !ImeiLogic.isValidPhoneNumber(phone)
                        ? ImeiLogic.synthesizeReason(originalEmpty, phone)
                        : "pass-through-foreign-subid";
            }
            if (!originalEmpty) {
                synthesizedActive = false; // real SIM wins
            } else if (synthesize) {
                synthesizedActive = true;
            }
            int slot = info.action == ImeiLogic.ACTION_SUB_LIST
                    ? ImeiLogic.SYNTH_SLOT : slotResult.slot;
            String sig = service + "|" + info.method + "|phone|" + slot
                    + "|" + slotResult.raw + "|"
                    + ImeiLogic.mask(phone) + "|" + reason + "|"
                    + slotResult.note;
            boolean logIt = !sig.equals(lastOutcomeSig);
            if (!synthesize) {
                if (logIt) {
                    lastOutcomeSig = sig;
                    log("pass-through " + service
                            + " method=" + info.method
                            + " field=phone slot=" + slot
                            + " raw=" + slotResult.raw
                            + " custom=" + ImeiLogic.mask(phone)
                            + " reason=" + reason
                            + " slotNote=" + slotResult.note
                            + " in " + processName);
                }
                reply.setDataPosition(0);
                return;
            }
            Parcelable subInfo = buildSyntheticSubscription(phone);
            if (subInfo == null) {
                reply.setDataPosition(0);
                return; // build failed: original reply untouched
            }
            reply.setDataSize(0);
            reply.setDataPosition(0);
            reply.writeNoException();
            if (info.action == ImeiLogic.ACTION_SUB_LIST) {
                List<Parcelable> list = new ArrayList<Parcelable>();
                list.add(subInfo);
                reply.writeTypedList(list);
            } else {
                reply.writeTypedObject(subInfo, 0);
            }
            reply.setDataPosition(0);
            if (logIt) {
                lastOutcomeSig = sig;
                log("rewrite " + service
                        + " method=" + info.method
                        + " field=phone slot=" + ImeiLogic.SYNTH_SLOT
                        + " subId=" + ImeiLogic.SYNTH_SUB_ID
                        + " custom=" + ImeiLogic.mask(phone)
                        + " reason=" + reason
                        + " slotNote=" + slotResult.note
                        + " in " + processName);
            }
        } catch (Throwable e) {
            try {
                reply.setDataPosition(0);
            } catch (Throwable ignored) {
            }
            log("synthesize subscription failed in " + processName
                    + ": " + e);
        }
    }

    /**
     * beta.148: answer getSlotIndex(synthSubId) with slot 0 when
     * the real service returns -1. Reply shape: writeNoException
     * then one int. Anything else passes through untouched.
     */
    private static void maybeFillSlotIndex(String service,
            MethodInfo info, Parcel data, Parcel reply) {
        try {
            reply.setDataPosition(0);
            int exception = reply.readInt();
            if (exception != 0) {
                reply.setDataPosition(0);
                return;
            }
            int originalSlot = reply.readInt();
            SlotResult slotResult = resolveSlot(service, info, data);
            String phone = prop("gsm.sim.phone_number");
            boolean fill = ImeiLogic.shouldFillSlotIndex(
                    slotResult.raw, originalSlot, phone);
            String sig = service + "|" + info.method + "|phone|slotIndex|"
                    + slotResult.raw + "|" + originalSlot + "|" + fill;
            if (!sig.equals(lastOutcomeSig)) {
                lastOutcomeSig = sig;
                log((fill ? "rewrite " : "pass-through ") + service
                        + " method=" + info.method
                        + " field=phone slot=" + ImeiLogic.SYNTH_SLOT
                        + " raw=" + slotResult.raw
                        + " stock=" + originalSlot
                        + " custom=" + ImeiLogic.mask(phone)
                        + " reason=" + (fill
                                ? "slot-index-fill-synthesized"
                                : "pass-through-slot-index")
                        + " in " + processName);
            }
            if (!fill) {
                reply.setDataPosition(0);
                return;
            }
            synthesizedActive = true;
            reply.setDataSize(0);
            reply.setDataPosition(0);
            reply.writeNoException();
            reply.writeInt(ImeiLogic.SYNTH_SLOT);
            reply.setDataPosition(0);
        } catch (Throwable e) {
            try {
                reply.setDataPosition(0);
            } catch (Throwable ignored) {
            }
            log("fill slot index failed in " + processName + ": " + e);
        }
    }

    /**
     * Build the synthesized SubscriptionInfo via its hidden Builder
     * (phone process is exempt from hidden-API blocks). Every
     * setter is best-effort: a missing/renamed setter on some
     * Android version must not lose the subscription itself —
     * Settings falls back to the line-1 binder rewrite when the
     * number field is empty. Null on hard failure (fail-open).
     */
    private static Parcelable buildSyntheticSubscription(String phone) {
        try {
            Class<?> builderClass = Class.forName(
                    "android.telephony.SubscriptionInfo$Builder");
            Object builder = builderClass.getDeclaredConstructor()
                    .newInstance();
            String name = ImeiLogic.subscriptionDisplayName(
                    prop("gsm.sim.operator.alpha"));
            String iccId = ImeiLogic.subscriptionIccId(
                    prop("gsm.sim.serial"));
            trySet(builder, "setId", int.class, ImeiLogic.SYNTH_SUB_ID);
            trySet(builder, "setSimSlotIndex", int.class,
                    ImeiLogic.SYNTH_SLOT);
            trySet(builder, "setIccId", String.class, iccId);
            trySet(builder, "setDisplayName", CharSequence.class, name);
            trySet(builder, "setCarrierName", CharSequence.class, name);
            trySet(builder, "setNumber", String.class, phone);
            trySet(builder, "setCountryIso", String.class, "");
            trySet(builder, "setCardString", String.class, iccId);
            trySet(builder, "setPortIndex", int.class, 0);
            Method build = builderClass.getMethod("build");
            Object info = build.invoke(builder);
            if (!(info instanceof Parcelable)) {
                return null;
            }
            // beta.148: verify the number actually landed in the
            // built SubscriptionInfo (Builder.setNumber is a
            // best-effort trySet; a renamed/removed setter would
            // silently leave it empty). Fall back to the mNumber
            // field, and log the masked read-back either way so
            // the status page shows which path carried it.
            String readBack = "";
            try {
                Object v = info.getClass().getMethod("getNumber")
                        .invoke(info);
                readBack = v == null ? "" : v.toString();
            } catch (Throwable ignored) {
            }
            if (!phone.equals(readBack)) {
                try {
                    Field f = info.getClass().getDeclaredField("mNumber");
                    f.setAccessible(true);
                    f.set(info, phone);
                    readBack = phone + "(field)";
                } catch (Throwable ignored) {
                    readBack = readBack + "(unfilled)";
                }
            }
            log("synthesized subscription number="
                    + ImeiLogic.mask(phone) + " readBack="
                    + ImeiLogic.mask(readBack.replace("(field)", "")
                            .replace("(unfilled)", ""))
                    + (readBack.endsWith("(field)") ? " via=field"
                            : readBack.endsWith("(unfilled)")
                                    ? " via=none" : " via=builder")
                    + " in " + processName);
            return (Parcelable) info;
        } catch (Throwable e) {
            log("buildSyntheticSubscription failed in " + processName
                    + ": " + e);
            return null;
        }
    }

    private static void trySet(Object target, String method,
                               Class<?> paramType, Object value) {
        try {
            Method m = target.getClass().getMethod(method, paramType);
            m.invoke(target, value);
        } catch (Throwable ignored) {
            // Best-effort setter; see buildSyntheticSubscription.
        }
    }

    /**
     * Pass-through Binder that rewrites selected String replies.
     *
     * Must extend Binder, not merely implement IBinder (beta.140 fix):
     * Parcel.writeStrongBinder throws for a plain IBinder that is
     * neither a Binder nor a BinderProxy, so the previous version's
     * ServiceManager.addService re-publish in com.android.phone
     * always failed silently and only the fragile client sCache path
     * remained. Binder.transact() is final and dispatches to
     * onTransact() for both local calls (sCache wrapper in the client
     * process) and remote calls (re-published wrapper reached through
     * a BinderProxy), so forwarding in onTransact covers both.
     */
    static final class WrapperBinder extends Binder {
        private final IBinder real;
        private final String service;

        WrapperBinder(IBinder real, String service) {
            this.real = real;
            this.service = service;
        }

        @Override
        protected boolean onTransact(int code, Parcel data, Parcel reply,
                                     int flags) throws RemoteException {
            MethodInfo info = codeMap(service).get(code);
            boolean ok = real.transact(code, data, reply, flags);
            if (ok && info != null && reply != null
                    && (flags & FLAG_ONEWAY) == 0) {
                maybeRewrite(service, info, data, reply);
            }
            return ok;
        }

        @Override
        public String getInterfaceDescriptor() {
            try {
                return real.getInterfaceDescriptor();
            } catch (RemoteException e) {
                return null;
            }
        }

        @Override
        public boolean pingBinder() {
            return real.pingBinder();
        }

        @Override
        public boolean isBinderAlive() {
            return real.isBinderAlive();
        }

        @Override
        public IInterface queryLocalInterface(String descriptor) {
            // Force the AIDL Proxy path so transact() above is always
            // in the loop, including inside com.android.phone itself.
            return null;
        }

        @Override
        public void dump(FileDescriptor fd, String[] args) {
            try {
                real.dump(fd, args);
            } catch (RemoteException ignored) {
            }
        }

        @Override
        public void dumpAsync(FileDescriptor fd, String[] args) {
            try {
                real.dumpAsync(fd, args);
            } catch (RemoteException ignored) {
            }
        }

        @Override
        public void linkToDeath(DeathRecipient recipient, int flags) {
            try {
                real.linkToDeath(recipient, flags);
            } catch (RemoteException ignored) {
            }
        }

        @Override
        public boolean unlinkToDeath(DeathRecipient recipient, int flags) {
            return real.unlinkToDeath(recipient, flags);
        }
    }
}
