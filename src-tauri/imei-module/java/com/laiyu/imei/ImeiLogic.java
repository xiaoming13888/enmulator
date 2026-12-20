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
        if (method.contains("Imei")) {
            return ACTION_IMEI; // getImeiForSubscriber, getPrimaryImei, ...
        }
        if (method.contains("Meid")) {
            return ACTION_MEID;
        }
        if (method.contains("DeviceId")) {
            // GSM device id is the IMEI (emulator modem is GSM).
            return ACTION_IMEI;
        }
        if (method.contains("Line1Number")) {
            return ACTION_PHONE;
        }
        return ACTION_NONE;
    }

    public static int argKind(String method) {
        if (method == null) {
            return ARG_NONE;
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
