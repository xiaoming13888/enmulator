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
 */
public final class ImeiLogic {

    public static final int ACTION_NONE = 0;
    public static final int ACTION_IMEI = 1;
    public static final int ACTION_MEID = 2;
    public static final int ACTION_PHONE = 3;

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
        // beta.146 defensive order: line-1 number first, so a name
        // mentioning both a number and a device id can never rewrite
        // the phone field with an IMEI (or vice versa). The beta.145
        // log showed a rewrite to the phone tail with no method name,
        // which read exactly like an IMEI rewrite gone wrong.
        if (method.contains("Line1Number")
                || method.contains("PhoneNumber")) {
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

    /** Log field name for an action/slot: imei, imei2, meid, phone. */
    public static String fieldName(int action, int slot) {
        switch (action) {
            case ACTION_IMEI:
                return slot == 1 ? "imei2" : "imei";
            case ACTION_MEID:
                return "meid";
            case ACTION_PHONE:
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
                return ARG_SLOT;
            case "getImeiForSubscriber":
            case "getMeidForSubscriber":
            case "getDeviceIdForSubscriber":
            case "getLine1NumberForSubscriber":
            case "getLine1NumberForDisplay":
                return ARG_SUB;
            case "getPrimaryImei":
            case "getDeviceId":
            case "getImei":
            case "getMeid":
            case "getLine1Number":
                return ARG_NONE;
            default:
                break;
        }
        if (method.contains("ForSlot") || method.contains("ForPhone")) {
            return ARG_SLOT;
        }
        if (method.contains("ForSubscriber") || method.contains("ForDisplay")) {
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
        if (slot > 0 && original == null) {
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
        // Never invent a second SIM identity the modem did not report.
        if (slot > 0 && original == null) {
            return null;
        }
        String want = customValue(action, slot, imei, imei2, meid, phone);
        return isValidForAction(action, want) ? want : null;
    }

    /** Mask an identifier for logs: keep only the last 4 characters. */
    public static String mask(String v) {
        if (v == null || v.length() <= 4) {
            return "****";
        }
        return "****" + v.substring(v.length() - 4);
    }
}
