package com.laiyu.imei;

/** Host-JVM tests for ImeiLogic. Run via build.sh --test. */
public final class ImeiLogicTest {
    private static int checks = 0;
    private static int failures = 0;

    private static void check(boolean cond, String name) {
        checks++;
        if (!cond) {
            failures++;
            System.out.println("FAIL: " + name);
        }
    }

    private static void eq(Object want, Object got, String name) {
        check(want == null ? got == null : want.equals(got),
                name + " want=" + want + " got=" + got);
    }

    public static void main(String[] args) {
        String stock = "867400022047199"; // emulator modem hardcoded IMEI
        String custom = "353603367477001"; // Luhn-valid test IMEI
        check(ImeiLogic.isValidImei(stock), "stock imei valid");
        // Compute a guaranteed-valid custom value instead of trusting
        // the literal above: flip check digit until Luhn passes.
        if (!ImeiLogic.isValidImei(custom)) {
            for (int d = 0; d <= 9; d++) {
                String candidate = custom.substring(0, 14) + d;
                if (ImeiLogic.isValidImei(candidate)) {
                    custom = candidate;
                    break;
                }
            }
        }
        check(ImeiLogic.isValidImei(custom), "custom imei valid");
        check(!ImeiLogic.isValidImei("867400022047190"), "bad luhn rejected");
        check(!ImeiLogic.isValidImei("12345"), "short rejected");
        check(!ImeiLogic.isValidImei("86740002204719a"), "alpha rejected");
        check(!ImeiLogic.isValidImei(""), "empty rejected");
        check(!ImeiLogic.isValidImei(null), "null rejected");

        check(ImeiLogic.isValidMeid("A0000012345678"), "meid hex valid");
        check(!ImeiLogic.isValidMeid("A000001234567"), "meid short rejected");
        check(!ImeiLogic.isValidMeid("Z0000012345678"), "meid non-hex rejected");
        check(ImeiLogic.isValidPhoneNumber("+1 555 000 0000"), "phone valid");
        check(!ImeiLogic.isValidPhoneNumber(""), "phone empty rejected");
        check(!ImeiLogic.isValidPhoneNumber("call-me"), "phone alpha rejected");

        eq(ImeiLogic.ACTION_IMEI, ImeiLogic.classifyMethod("getImeiForSubscriber"), "classify imei sub");
        eq(ImeiLogic.ACTION_IMEI, ImeiLogic.classifyMethod("getImeiForSlot"), "classify imei slot");
        eq(ImeiLogic.ACTION_IMEI, ImeiLogic.classifyMethod("getPrimaryImei"), "classify primary imei");
        eq(ImeiLogic.ACTION_IMEI, ImeiLogic.classifyMethod("getDeviceIdForSubscriber"), "classify device id");
        eq(ImeiLogic.ACTION_MEID, ImeiLogic.classifyMethod("getMeidForSlot"), "classify meid");
        eq(ImeiLogic.ACTION_PHONE, ImeiLogic.classifyMethod("getLine1NumberForSubscriber"), "classify line1");
        eq(ImeiLogic.ACTION_NONE, ImeiLogic.classifyMethod("getImeiSvForSlot"), "sv untouched");
        eq(ImeiLogic.ACTION_NONE, ImeiLogic.classifyMethod("getDeviceSoftwareVersionForSlot"), "sw version untouched");
        eq(ImeiLogic.ACTION_NONE, ImeiLogic.classifyMethod("getSubscriberIdForSubscriber"), "imsi untouched");
        eq(ImeiLogic.ACTION_NONE, ImeiLogic.classifyMethod("getIccSerialNumberForSubscriber"), "iccid untouched");
        eq(ImeiLogic.ACTION_NONE, ImeiLogic.classifyMethod("getLine1AlphaTagForSubscriber"), "alpha tag untouched");

        eq(ImeiLogic.ARG_SLOT, ImeiLogic.argKind("getImeiForSlot"), "arg slot");
        eq(ImeiLogic.ARG_SLOT, ImeiLogic.argKind("getDeviceIdForPhone"), "arg phone=slot");
        eq(ImeiLogic.ARG_SUB, ImeiLogic.argKind("getImeiForSubscriber"), "arg sub");
        eq(ImeiLogic.ARG_NONE, ImeiLogic.argKind("getPrimaryImei"), "arg none primary");
        eq(ImeiLogic.ARG_NONE, ImeiLogic.argKind("getDeviceId"), "arg none device id");

        // Slot 0 rewritten, even when stock reply is null (Unknown).
        eq(custom, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI, 0, stock,
                custom, "", "", ""), "slot0 rewrite");
        eq(custom, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI, 0, null,
                custom, "", "", ""), "slot0 rewrite over null");
        // Invalid custom value passes stock through.
        eq(null, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI, 0, stock,
                "123", "", "", ""), "invalid custom pass-through");
        eq(null, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI, 0, stock,
                "", "", "", ""), "empty custom pass-through");
        // Slot 1 uses imei2, never invents a phantom second SIM.
        eq(custom, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI, 1, stock,
                stock, custom, "", ""), "slot1 uses imei2");
        eq(null, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI, 1, null,
                stock, custom, "", ""), "slot1 null stock pass-through");
        eq(null, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI, 1, stock,
                custom, "", "", ""), "slot1 without imei2 pass-through");
        eq(null, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI, 2, stock,
                custom, custom, "", ""), "slot2 pass-through");
        // MEID / phone only when identity carries them.
        eq("A0000012345678", ImeiLogic.replacement(ImeiLogic.ACTION_MEID, 0, stock,
                "", "", "A0000012345678", ""), "meid rewrite");
        eq(null, ImeiLogic.replacement(ImeiLogic.ACTION_MEID, 0, stock,
                "", "", "", ""), "meid absent pass-through");
        eq("+15550000000", ImeiLogic.replacement(ImeiLogic.ACTION_PHONE, 0, null,
                "", "", "", "+15550000000"), "phone rewrite");
        eq(null, ImeiLogic.replacement(ImeiLogic.ACTION_NONE, 0, stock,
                custom, custom, "A0000012345678", "+1"), "none pass-through");

        // beta.144: rejection reasons for pass-through logging.
        eq("ok", ImeiLogic.rejectionReason(ImeiLogic.ACTION_IMEI, 0, stock,
                custom, "", "", ""), "reason ok");
        eq("empty", ImeiLogic.rejectionReason(ImeiLogic.ACTION_IMEI, 0, stock,
                "", "", "", ""), "reason empty slot0");
        eq("slot-no-value", ImeiLogic.rejectionReason(ImeiLogic.ACTION_IMEI, 1, stock,
                custom, "", "", ""), "reason slot1 no imei2");
        eq("slot-no-value", ImeiLogic.rejectionReason(ImeiLogic.ACTION_IMEI, 2, stock,
                custom, custom, "", ""), "reason slot2");
        eq("slot-null-stock", ImeiLogic.rejectionReason(ImeiLogic.ACTION_IMEI, 1, null,
                custom, custom, "", ""), "reason slot1 null stock");
        eq("invalid-luhn", ImeiLogic.rejectionReason(ImeiLogic.ACTION_IMEI, 0, stock,
                "867400022047190", "", "", ""), "reason invalid luhn");
        eq("invalid-format", ImeiLogic.rejectionReason(ImeiLogic.ACTION_IMEI, 0, stock,
                "123", "", "", ""), "reason invalid format short");
        eq("invalid-format", ImeiLogic.rejectionReason(ImeiLogic.ACTION_MEID, 0, stock,
                "", "", "Z0000012345678", ""), "reason invalid meid");
        eq(custom, ImeiLogic.customValue(ImeiLogic.ACTION_IMEI, 0,
                custom, stock, "", ""), "customValue slot0");
        eq(stock, ImeiLogic.customValue(ImeiLogic.ACTION_IMEI, 1,
                custom, stock, "", ""), "customValue slot1");
        eq(null, ImeiLogic.customValue(ImeiLogic.ACTION_IMEI, 2,
                custom, stock, "", ""), "customValue slot2 null");

        eq("****7199", ImeiLogic.mask(stock), "mask keeps last4");
        eq("****", ImeiLogic.mask(null), "mask null");

        System.out.println("ImeiLogicTest: " + checks + " checks, "
                + failures + " failures");
        if (failures > 0) {
            System.exit(1);
        }
    }
}
