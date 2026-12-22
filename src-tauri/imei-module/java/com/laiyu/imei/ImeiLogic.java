package com.laiyu.imei;

/**
 * Pure decision logic for the Laiyu IMEI Zygisk module.
 *
 * No Android dependencies so it can be unit-tested on the host JVM
 * (see java-test/). ImeiHook supplies the Android/binder plumbing.
 *
 * Rules:
 *  - Only a valid 15-digit Luhn IMEI from persist.radio.imei /
 *    persist.radio.imei2 replaces the stock modem value. Anything else
 *    passes the original reply through untouched.
 *  - Slot 0 is rewritten even when the stock reply is null (Settings
 *    would otherwise show "Unknown"); slot >= 1 is only rewritten when
 *    the stock reply is non-null, so a single-SIM phone never gains a
 *    phantom second IMEI.
 *  - IMEI SV / device software version is never touched: the identity
 *    carries no SV, so the stock SV (01 on the emulator modem) stays.
 *  - MEID / line-1 number are rewritten only when the identity already
 *    carries them (persist.radio.meid / gsm.sim.phone_number) and the
 *    value is well-formed.
 *  - beta.147: the phone number is exempt from the slot >= 1
 *    null-stock guard (Settings asks by subscription id, which does
 *    not resolve to a slot when there is no SIM, so the stock reply
 *    is null/empty exactly when the custom number must fill in).
 *    IMEI/MEID keep the guard: never invent a second SIM identity.
 *  - beta.149: cover every number-returning method, not just
 *    line-1: ISub.getPhoneNumberFromFirstAvailableSource (the
 *    SubscriptionManager.getPhoneNumber(subId) path Android 15
 *    Settings uses; beta.148 classified only exact getPhoneNumber
 *    on isub, so that call was invisible and About stayed
 *    "Unknown"), getPhoneNumber(subId, source, ...),
 *    getMsisdn[ForSubscriber], getNumber* getters. Setters
 *    (setPhoneNumber/setDisplayNumber), voicemail and alpha-tag
 *    methods are never touched. A non-empty stock number from a
 *    real SIM passes through; the custom number fills only an
 *    empty/null stock reply or while the synthesized
 *    subscription is active.
 *  - beta.147: with no SIM the emulator has no active subscription,
 *    and Settings' PhoneNumberPreferenceController returns "Unknown"
 *    without ever calling a line-1 method when the active
 *    subscription list is empty. So the isub service is wrapped too:
 *    only when the original active-subscription reply is empty/null
 *    (a real SIM always wins, untouched) and a valid custom phone
 *    number exists, one subscription for slot 0 is synthesized.
 */
public final class ImeiLogic {

    public static final int ACTION_NONE = 0;
    public static final int ACTION_IMEI = 1;
    public static final int ACTION_MEID = 2;
    public static final int ACTION_PHONE = 3;
    /** isub getActiveSubscriptionInfoList: synthesize list when empty. */
    public static final int ACTION_SUB_LIST = 4;
    /** isub getActiveSubscriptionInfo[ForSimSlotIndex]: synthesize
     *  the slot-0 subscription when the original reply is null. */
    public static final int ACTION_SUB_INFO = 5;
    /** isub getSlotIndex: answer slot 0 for our synthesized subId
     *  when the real service knows no such subscription (-1). */
    public static final int ACTION_SLOT_INDEX = 6;

    /** Subscription id of the synthesized slot-0 subscription. */
    public static final int SYNTH_SUB_ID = 1;
    /** Slot index of the synthesized subscription. */
    public static final int SYNTH_SLOT = 0;

    /** How the first int argument of an AIDL method should be read. */
    public static final int ARG_NONE = 0; // no slot/sub argument: slot 0
    public static final int ARG_SLOT = 1; // first int is a slot/phone id
    public static final int ARG_SUB = 2;  // first int is a subscription id

    private ImeiLogic() {
    }

    public static boolean isValidImei(String v) {
        if (v == null || v.length() != 15) {
            return false;
        }
        int sum = 0;
        for (int i = 0; i < 15; i++) {
            char c = v.charAt(i);
            if (c < '0' || c > '9') {
                return false;
            }
            int d = c - '0';
            if ((i & 1) == 1) {
                d *= 2;
                if (d > 9) {
                    d -= 9;
                }
            }
            sum += d;
        }
        return sum % 10 == 0;
    }

    public static boolean isValidMeid(String v) {
        if (v == null || v.length() != 14) {
            return false;
        }
        for (int i = 0; i < 14; i++) {
            char c = v.charAt(i);
            boolean hex = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f')
                    || (c >= 'A' && c <= 'F');
            if (!hex) {
                return false;
            }
        }
        return true;
    }

    public static boolean isValidPhoneNumber(String v) {
        if (v == null || v.length() == 0 || v.length() > 32) {
            return false;
        }
        for (int i = 0; i < v.length(); i++) {
            char c = v.charAt(i);
            boolean ok = (c >= '0' && c <= '9') || c == '+' || c == '*'
                    || c == '#' || c == ' ' || c == '-';
            if (!ok) {
                return false;
            }
        }
        return true;
    }

    /**
     * Classify an AIDL method name (from a Stub TRANSACTION_* field)
     * into an action, or ACTION_NONE to pass through. Name-based so it
     * keeps working across Android versions whose AIDL transaction
     * codes differ; the codes themselves are read at runtime.
     */
    public static int classifyMethod(String method) {
        if (method == null) {
            return ACTION_NONE;
        }
        // IMEI SV / software version: identity has no SV, keep stock.
        if (method.contains("Sv") || method.contains("SoftwareVersion")) {
            return ACTION_NONE;
        }
        // beta.149: never touch setters or non-subscriber numbers.
        if (!method.startsWith("get")
                || method.contains("VoiceMail")
                || method.contains("AlphaTag")
                || method.contains("Emergency")) {
            return ACTION_NONE;
        }
        // beta.146 defensive order: line-1 number first, so a name
        // mentioning both a number and a device id can never rewrite
        // the phone field with an IMEI (or vice versa). The beta.145
        // log showed a rewrite to the phone tail with no method name,
        // which read exactly like an IMEI rewrite gone wrong.
        // beta.149: MSISDN is the same subscriber number under its
        // other AIDL name (IPhoneSubInfo.getMsisdn[ForSubscriber]).
        if (method.contains("Line1Number")
                || method.contains("PhoneNumber")
                || method.contains("Msisdn")
                || method.equals("getNumber")
                || method.startsWith("getNumberFor")
                || method.startsWith("getNumberFrom")
                || method.equals("getDisplayNumber")) {
            return ACTION_PHONE;
        }
        if (method.contains("Meid")) {
            return ACTION_MEID;
        }
        if (method.contains("Imei")) {
            return ACTION_IMEI; // getImeiForSubscriber, getPrimaryImei, ...
        }
        if (method.contains("DeviceId")) {
            // GSM device id is the IMEI (emulator modem is GSM).
            return ACTION_IMEI;
        }
        return ACTION_NONE;
    }

    /** True for a number-returning getter name (log enumeration). */
    public static boolean isNumberMethodName(String method) {
        return method != null && method.startsWith("get")
                && (method.contains("Number") || method.contains("Msisdn")
                        || method.contains("Line1"));
    }

    /**
     * beta.147: classify an ISub ("isub") AIDL method name. Exact
     * names only — the isub surface is wide (all-subscription lists,
     * setters, listeners) and only these four reads may be touched;
     * everything else passes through. getPhoneNumber is a plain
     * String reply filled like a line-1 number.
     */
    public static int classifyIsubMethod(String method) {
        if (method == null) {
            return ACTION_NONE;
        }
        switch (method) {
            case "getActiveSubscriptionInfoList":
                return ACTION_SUB_LIST;
            case "getActiveSubscriptionInfoForSimSlotIndex":
            case "getActiveSubscriptionInfo":
                return ACTION_SUB_INFO;
            case "getPhoneNumber":
            case "getPhoneNumberFromFirstAvailableSource":
                return ACTION_PHONE;
            case "getSlotIndex":
                return ACTION_SLOT_INDEX;
            default:
                // beta.149: any other number getter on isub
                // (getMsisdn*, getLine1Number*, getNumber*) is a
                // plain String reply filled like a line-1 number;
                // setters and everything else pass through.
                return classifyMethod(method) == ACTION_PHONE
                        ? ACTION_PHONE : ACTION_NONE;
        }
    }

    /** Log field name for an action/slot: imei, imei2, meid, phone. */
    public static String fieldName(int action, int slot) {
        switch (action) {
            case ACTION_IMEI:
                return slot == 1 ? "imei2" : "imei";
            case ACTION_MEID:
                return "meid";
            case ACTION_PHONE:
            case ACTION_SUB_LIST:
            case ACTION_SUB_INFO:
            case ACTION_SLOT_INDEX:
                return "phone";
            default:
                return "none";
        }
    }

    /**
     * How the slot/subscription argument of a classified method is
     * laid out in the request parcel (after the interface token).
     * Explicit table for the known IPhoneSubInfo / ITelephony AIDL
     * signatures (Android 15); suffix heuristic as fallback for
     * names a future Android adds. ARG_NONE methods take only
     * (callingPackage, callingFeatureId) strings and mean slot 0.
     * Every ARG_SLOT/ARG_SUB method in the table carries its int
     * first, before the callingPackage string.
     */
    public static int argKind(String method) {
        if (method == null) {
            return ARG_NONE;
        }
        switch (method) {
            case "getImeiForSlot":
            case "getMeidForSlot":
            case "getDeviceIdForSlot":
            case "getDeviceIdForPhone":
            case "getImeiForPhone":
            case "getMeidForPhone":
            case "getActiveSubscriptionInfoForSimSlotIndex":
                return ARG_SLOT;
            case "getImeiForSubscriber":
            case "getMeidForSubscriber":
            case "getDeviceIdForSubscriber":
            case "getLine1NumberForSubscriber":
            case "getLine1NumberForDisplay":
            case "getMsisdnForSubscriber":
            case "getNumberForSubscriber":
            case "getActiveSubscriptionInfo":
            case "getPhoneNumber":
            case "getPhoneNumberFromFirstAvailableSource":
            case "getSlotIndex":
                return ARG_SUB;
            case "getPrimaryImei":
            case "getDeviceId":
            case "getImei":
            case "getMeid":
            case "getLine1Number":
            case "getMsisdn":
            case "getNumber":
            case "getDisplayNumber":
            case "getActiveSubscriptionInfoList":
                return ARG_NONE;
            default:
                break;
        }
        if (method.contains("ForSlot") || method.contains("ForPhone")) {
            return ARG_SLOT;
        }
        if (method.contains("ForSubscriber") || method.contains("ForDisplay")
                || method.startsWith("getPhoneNumber")
                || method.startsWith("getNumberFor")
                || method.startsWith("getNumberFrom")) {
            return ARG_SUB;
        }
        return ARG_NONE;
    }

    /**
     * beta.146: a parsed slot/sub value is only trusted when it is
     * plausible. The beta.145 phone-service log showed
     * slot=1398362964 (0x53595354, the 'SYST' interface-token magic)
     * because the token was parsed by hand as int+String; the
     * garbage slot then passed through as "slot-no-value" and About
     * phone kept the stock IMEI. Garbage now falls back to slot 0
     * (single-SIM emulator) with the fallback named in the log.
     *
     * @param rawValue     first int argument as parsed (slot or subId)
     * @param subSlotIndex SubscriptionManager.getSlotIndex(rawValue)
     *                     for ARG_SUB, else ignored
     */
    public static boolean plausibleRaw(int argKind, int rawValue,
                                       int subSlotIndex) {
        switch (argKind) {
            case ARG_SLOT:
                return rawValue == 0 || rawValue == 1;
            case ARG_SUB:
                return subSlotIndex == 0 || subSlotIndex == 1;
            default:
                return true;
        }
    }

    /** Resolved slot 0/1; any implausible parse falls back to 0. */
    public static int validateSlot(int argKind, int rawValue,
                                   int subSlotIndex) {
        switch (argKind) {
            case ARG_SLOT:
                return plausibleRaw(argKind, rawValue, subSlotIndex)
                        ? rawValue : 0;
            case ARG_SUB:
                return plausibleRaw(argKind, rawValue, subSlotIndex)
                        ? subSlotIndex : 0;
            default:
                return 0;
        }
    }

    /**
     * Why validateSlot chose its slot: "ok", "none" (no slot arg),
     * "slot-parse-fallback" (garbage slot int), "sub-fallback"
     * (subscription id did not resolve to a slot).
     */
    public static String slotNote(int argKind, int rawValue,
                                  int subSlotIndex) {
        switch (argKind) {
            case ARG_SLOT:
                return plausibleRaw(argKind, rawValue, subSlotIndex)
                        ? "ok" : "slot-parse-fallback";
            case ARG_SUB:
                return plausibleRaw(argKind, rawValue, subSlotIndex)
                        ? "ok" : "sub-fallback";
            default:
                return "none";
        }
    }

    /**
     * Decide the replacement string for a reply, or null to pass the
     * original reply through unchanged.
     *
     * @param action   ACTION_* from classifyMethod
     * @param slot     resolved slot index (0-based); negative = unknown
     * @param original string the telephony stack reported (may be null)
     * @param imei     persist.radio.imei value (may be null/empty)
     * @param imei2    persist.radio.imei2 value
     * @param meid     persist.radio.meid value
     * @param phone    gsm.sim.phone_number value
     */
    /**
     * The raw custom value selected for an action/slot, before
     * validation. Null when the identity carries no value for that
     * slot at all (slot >= 2 IMEI, unknown action); empty string when
     * the slot exists but no value was configured. beta.144: the hook
     * logs this (masked) with rejectionReason() so a pass-through in
     * imei.log names exactly what the module read — the beta.143 log
     * only said "no valid custom value" while the real cause was
     * com.android.phone being unable to read persist.radio.* props.
     */
    public static String customValue(int action, int slot, String imei,
                                     String imei2, String meid,
                                     String phone) {
        if (slot < 0) {
            slot = 0;
        }
        switch (action) {
            case ACTION_IMEI:
                return slot == 0 ? imei : (slot == 1 ? imei2 : null);
            case ACTION_MEID:
                return meid;
            case ACTION_PHONE:
                return phone;
            default:
                return null;
        }
    }

    public static boolean isValidForAction(int action, String v) {
        switch (action) {
            case ACTION_IMEI:
                return isValidImei(v);
            case ACTION_MEID:
                return isValidMeid(v);
            case ACTION_PHONE:
                return isValidPhoneNumber(v);
            default:
                return false;
        }
    }

    /**
     * Why replacement() would pass through, or "ok" when it rewrites:
     * "empty" (nothing configured/read for slot 0), "slot-no-value"
     * (no identity value for this slot), "slot-null-stock" (slot >= 1
     * and the modem reported nothing — never invent a second SIM),
     * "invalid-luhn" (15 digits, bad check digit), "invalid-format"
     * (anything else malformed).
     */
    public static String rejectionReason(int action, int slot,
                                         String original, String imei,
                                         String imei2, String meid,
                                         String phone) {
        if (slot < 0) {
            slot = 0;
        }
        // beta.147: phone exempt — see class doc. IMEI/MEID keep it.
        if (action != ACTION_PHONE && slot > 0 && original == null) {
            return "slot-null-stock";
        }
        String want = customValue(action, slot, imei, imei2, meid, phone);
        if (want == null) {
            return "slot-no-value";
        }
        if (want.length() == 0) {
            return slot > 0 ? "slot-no-value" : "empty";
        }
        if (isValidForAction(action, want)) {
            return "ok";
        }
        if (action == ACTION_IMEI && want.length() == 15
                && want.matches("[0-9]+")) {
            return "invalid-luhn";
        }
        return "invalid-format";
    }

    public static String replacement(int action, int slot, String original,
                                     String imei, String imei2,
                                     String meid, String phone) {
        if (slot < 0) {
            slot = 0;
        }
        // Never invent a second SIM identity the modem did not
        // report. beta.147: the phone number is exempt — with no
        // SIM the stock reply is null/empty at any slot/subscription
        // the caller asks about, and filling it is the whole point;
        // it cannot create a phantom IMEI/MEID.
        if (action != ACTION_PHONE && slot > 0 && original == null) {
            return null;
        }
        String want = customValue(action, slot, imei, imei2, meid, phone);
        return isValidForAction(action, want) ? want : null;
    }

    /**
     * beta.147: synthesize the slot-0 subscription only when the
     * original active-subscription reply carried nothing (empty
     * list / null info) and a valid custom phone number exists.
     * A non-empty original means a real SIM/subscription is present
     * and always wins untouched.
     */
    public static boolean shouldSynthesizeSubscription(
            boolean originalEmpty, String phone) {
        return originalEmpty && isValidPhoneNumber(phone);
    }

    /**
     * Slot-addressed variant (getActiveSubscriptionInfoForSimSlotIndex):
     * only slot 0 is synthesized; a slot >= 1 request passes through
     * so a single-SIM phone never gains a phantom second SIM.
     */
    public static boolean shouldSynthesizeForSlot(
            int slot, boolean originalEmpty, String phone) {
        return slot == SYNTH_SLOT
                && shouldSynthesizeSubscription(originalEmpty, phone);
    }

    /**
     * Subscription-addressed variant (getActiveSubscriptionInfo):
     * only our own synthesized subId is answered; any other subId
     * (including INVALID_SUBSCRIPTION_ID) passes through.
     */
    public static boolean shouldSynthesizeForSubId(
            int subId, boolean originalEmpty, String phone) {
        return subId == SYNTH_SUB_ID
                && shouldSynthesizeSubscription(originalEmpty, phone);
    }

    /** Why a subscription reply was / was not synthesized (log). */
    public static String synthesizeReason(boolean originalEmpty,
                                          String phone) {
        if (!originalEmpty) {
            return "pass-through-real-subscription";
        }
        if (!isValidPhoneNumber(phone)) {
            return "pass-through-no-valid-phone";
        }
        return "synthesized-subscription";
    }

    /**
     * Display/carrier name for the synthesized subscription: the
     * identity's operator name when present, else a neutral "SIM".
     * Control characters are stripped (the value crosses identity.txt
     * and a root shell script on its way here).
     */
    public static String subscriptionDisplayName(String operatorName) {
        if (operatorName == null) {
            return "SIM";
        }
        StringBuilder out = new StringBuilder();
        for (int i = 0; i < operatorName.length() && out.length() < 32; i++) {
            char c = operatorName.charAt(i);
            if (c >= 0x20 && c != 0x7f) {
                out.append(c);
            }
        }
        String name = out.toString().trim();
        return name.length() == 0 ? "SIM" : name;
    }

    /**
     * ICCID for the synthesized subscription: the identity's SIM
     * serial when it looks like one (18-22 digits), else empty —
     * never invent an ICCID the identity does not carry.
     */
    public static String subscriptionIccId(String simSerial) {
        if (simSerial == null) {
            return "";
        }
        String v = simSerial.trim();
        if (v.length() < 18 || v.length() > 22) {
            return "";
        }
        for (int i = 0; i < v.length(); i++) {
            char c = v.charAt(i);
            if (c < '0' || c > '9') {
                return "";
            }
        }
        return v;
    }

    /**
     * beta.149: fill a number reply with the custom number only
     * when the stock reply carries nothing (empty/null: no SIM, or
     * a SIM with no MSISDN recorded) or while our synthesized
     * subscription is the active one. A non-empty stock number
     * with no synthesized subscription is a real SIM's number and
     * passes through untouched.
     */
    public static boolean shouldFillPhone(String original,
            boolean synthesizedActive, String phone) {
        if (!isValidPhoneNumber(phone)) {
            return false;
        }
        return synthesizedActive || original == null
                || original.length() == 0;
    }

    /** Why a number reply was / was not filled (log). */
    public static String phoneFillReason(String original,
            boolean synthesizedActive, String phone) {
        if (!isValidPhoneNumber(phone)) {
            return "pass-through-no-valid-phone";
        }
        if (synthesizedActive) {
            return "fill-synthesized-active";
        }
        if (original == null || original.length() == 0) {
            return "fill-empty-stock";
        }
        return "pass-through-real-number";
    }

    /**
     * beta.148: Settings reads the number via
     * TelephonyManager.createForSubscriptionId(synthSubId)
     * .getLine1Number() -> ITelephony.getLine1NumberForDisplay.
     * The synthesized subId is not a real subscription, so the
     * phone service answers with an exception parcel (invalid
     * subId) instead of an empty string; beta.147 passed exception
     * replies through untouched and About kept "Unknown" while
     * SIM status already showed the synthesized carrier. Fill a
     * phone-number exception reply with the custom number only
     * while our synthesized subscription is the active one (an
     * empty original active list was observed); a real SIM's
     * exception (permission etc.) passes through untouched.
     */
    public static boolean shouldFillPhoneException(
            boolean synthesizedActive, String phone) {
        return synthesizedActive && isValidPhoneNumber(phone);
    }

    /** Why a phone exception reply was / was not filled (log). */
    public static String phoneExceptionReason(
            boolean synthesizedActive, String phone) {
        if (!synthesizedActive) {
            return "pass-through-exception-real-subscription";
        }
        if (!isValidPhoneNumber(phone)) {
            return "pass-through-exception-no-valid-phone";
        }
        return "exception-fill-synthesized";
    }

    /**
     * beta.148: getSlotIndex(synthSubId) on the real service
     * returns -1 (no such subscription), which makes callers
     * treat the synthesized subscription as invalid. Answer
     * slot 0 only for our own subId, only when the original
     * reply is -1, and only with a valid custom number (the
     * same condition under which the subscription is
     * synthesized at all). A real subId 1 already returns 0.
     */
    public static boolean shouldFillSlotIndex(
            int subId, int originalSlot, String phone) {
        return subId == SYNTH_SUB_ID && originalSlot < 0
                && isValidPhoneNumber(phone);
    }

    /** Mask an identifier for logs: keep only the last 4 characters. */
    public static String mask(String v) {
        if (v == null || v.length() <= 4) {
            return "****";
        }
        return "****" + v.substring(v.length() - 4);
    }
}
