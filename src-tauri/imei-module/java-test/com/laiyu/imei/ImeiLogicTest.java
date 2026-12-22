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


        // beta.146: distinct sentinel per field. Every classified
        // method on both stubs must map to exactly one field and
        // return that field's sentinel only — the beta.145 log could
        // not tell a getLine1Number rewrite (phone tail) from an
        // IMEI rewrite because it named no method/field.
        String sImei = validImeiWithPrefix("35360336747799");
        String sImei2 = validImeiWithPrefix("35360336747798");
        String sMeid = "A0000012343726";
        String sPhone = "+15550004881";
        check(!sImei.equals(sImei2), "sentinel imeis distinct");
        // {method, action, argKind, slot, field, sentinel}
        Object[][] table = {
            {"getDeviceId", ImeiLogic.ACTION_IMEI, ImeiLogic.ARG_NONE, 0, "imei", sImei},
            {"getDeviceIdForSlot", ImeiLogic.ACTION_IMEI, ImeiLogic.ARG_SLOT, 0, "imei", sImei},
            {"getDeviceIdForPhone", ImeiLogic.ACTION_IMEI, ImeiLogic.ARG_SLOT, 0, "imei", sImei},
            {"getDeviceIdForSubscriber", ImeiLogic.ACTION_IMEI, ImeiLogic.ARG_SUB, 0, "imei", sImei},
            {"getImeiForSlot", ImeiLogic.ACTION_IMEI, ImeiLogic.ARG_SLOT, 0, "imei", sImei},
            {"getImeiForSubscriber", ImeiLogic.ACTION_IMEI, ImeiLogic.ARG_SUB, 0, "imei", sImei},
            {"getPrimaryImei", ImeiLogic.ACTION_IMEI, ImeiLogic.ARG_NONE, 0, "imei", sImei},
            {"getMeidForSlot", ImeiLogic.ACTION_MEID, ImeiLogic.ARG_SLOT, 0, "meid", sMeid},
            {"getLine1Number", ImeiLogic.ACTION_PHONE, ImeiLogic.ARG_NONE, 0, "phone", sPhone},
            {"getLine1NumberForSubscriber", ImeiLogic.ACTION_PHONE, ImeiLogic.ARG_SUB, 0, "phone", sPhone},
            {"getLine1NumberForDisplay", ImeiLogic.ACTION_PHONE, ImeiLogic.ARG_SUB, 0, "phone", sPhone},
        };
        for (Object[] row : table) {
            String method = (String) row[0];
            int action = (Integer) row[1];
            int slot = (Integer) row[3];
            eq(action, ImeiLogic.classifyMethod(method), "table classify " + method);
            eq(row[2], ImeiLogic.argKind(method), "table argKind " + method);
            eq(row[4], ImeiLogic.fieldName(action, slot), "table field " + method);
            eq(row[5], ImeiLogic.replacement(action, slot, stock,
                    sImei, sImei2, sMeid, sPhone), "table sentinel " + method);
            eq(row[5], ImeiLogic.customValue(action, slot,
                    sImei, sImei2, sMeid, sPhone), "table custom " + method);
        }
        // Slot 1 IMEI methods return imei2 sentinel, field imei2.
        eq("imei2", ImeiLogic.fieldName(ImeiLogic.ACTION_IMEI, 1), "field imei2");
        eq(sImei2, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI, 1, stock,
                sImei, sImei2, sMeid, sPhone), "slot1 sentinel imei2");
        // Defensive classify order: line-1 wins over device-id/imei.
        eq(ImeiLogic.ACTION_PHONE,
                ImeiLogic.classifyMethod("getLine1NumberForDeviceId"),
                "classify line1 before deviceid");
        eq(ImeiLogic.ACTION_PHONE,
                ImeiLogic.classifyMethod("getPhoneNumberForSubscriber"),
                "classify phone number");
        eq(ImeiLogic.ARG_SUB,
                ImeiLogic.argKind("getPhoneNumberForSubscriber"),
                "arg phone number sub");
        eq(ImeiLogic.ACTION_NONE,
                ImeiLogic.classifyMethod("getImeiSvForSubscriber"),
                "sv sub untouched");

        // beta.146 slot validation: garbage (the beta.145 'SYST'
        // magic 1398362964) falls back to slot 0, never passes
        // through as slot-no-value.
        int syst = 1398362964;
        check(!ImeiLogic.plausibleRaw(ImeiLogic.ARG_SLOT, syst, -1),
                "syst slot implausible");
        eq(0, ImeiLogic.validateSlot(ImeiLogic.ARG_SLOT, syst, -1),
                "syst slot falls back 0");
        eq("slot-parse-fallback",
                ImeiLogic.slotNote(ImeiLogic.ARG_SLOT, syst, -1),
                "syst slot note");
        eq(sImei, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI,
                ImeiLogic.validateSlot(ImeiLogic.ARG_SLOT, syst, -1),
                stock, sImei, sImei2, sMeid, sPhone),
                "syst fallback rewrites slot0 imei");
        eq(1, ImeiLogic.validateSlot(ImeiLogic.ARG_SLOT, 1, -1), "slot1 ok");
        eq("ok", ImeiLogic.slotNote(ImeiLogic.ARG_SLOT, 1, -1), "slot1 note ok");
        eq(0, ImeiLogic.validateSlot(ImeiLogic.ARG_SLOT, -1, -1),
                "negative slot falls back");
        eq(0, ImeiLogic.validateSlot(ImeiLogic.ARG_SLOT, 2, -1),
                "slot2 falls back");
        // Subscription ids resolve through getSlotIndex.
        eq(1, ImeiLogic.validateSlot(ImeiLogic.ARG_SUB, 7, 1), "sub slot1");
        eq("ok", ImeiLogic.slotNote(ImeiLogic.ARG_SUB, 7, 1), "sub note ok");
        eq(0, ImeiLogic.validateSlot(ImeiLogic.ARG_SUB, syst, -1),
                "garbage sub falls back 0");
        eq("sub-fallback", ImeiLogic.slotNote(ImeiLogic.ARG_SUB, syst, -1),
                "garbage sub note");
        eq(0, ImeiLogic.validateSlot(ImeiLogic.ARG_SUB, 7, -1),
                "unresolved sub falls back 0");
        eq(0, ImeiLogic.validateSlot(ImeiLogic.ARG_NONE, syst, -1),
                "arg none slot0");
        eq("none", ImeiLogic.slotNote(ImeiLogic.ARG_NONE, syst, -1),
                "arg none note");

        // beta.147: phone fills empty/null stock at any slot (the
        // no-SIM case: subscription-addressed line-1 asks resolve to
        // no slot and the stock reply is null), while the IMEI/MEID
        // slot >= 1 null-stock guard stays intact.
        eq(sPhone, ImeiLogic.replacement(ImeiLogic.ACTION_PHONE, 0, null,
                sImei, sImei2, sMeid, sPhone), "phone fill null slot0");
        eq(sPhone, ImeiLogic.replacement(ImeiLogic.ACTION_PHONE, 0, "",
                sImei, sImei2, sMeid, sPhone), "phone fill empty slot0");
        eq(sPhone, ImeiLogic.replacement(ImeiLogic.ACTION_PHONE, 1, null,
                sImei, sImei2, sMeid, sPhone), "phone fill null slot1");
        eq(sPhone, ImeiLogic.replacement(ImeiLogic.ACTION_PHONE, 1, "",
                sImei, sImei2, sMeid, sPhone), "phone fill empty slot1");
        eq("ok", ImeiLogic.rejectionReason(ImeiLogic.ACTION_PHONE, 1, null,
                sImei, sImei2, sMeid, sPhone), "phone slot1 null reason ok");
        eq(null, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI, 1, null,
                sImei, sImei2, sMeid, sPhone), "imei slot1 null guard intact");
        eq("slot-null-stock", ImeiLogic.rejectionReason(
                ImeiLogic.ACTION_IMEI, 1, null, sImei, sImei2, sMeid, sPhone),
                "imei slot1 null reason intact");
        eq(null, ImeiLogic.replacement(ImeiLogic.ACTION_MEID, 1, null,
                sImei, sImei2, sMeid, sPhone), "meid slot1 null guard intact");
        // IMEI rewrite regression with the phone sentinel present:
        // an IMEI method never returns the phone value and vice versa.
        eq(sImei, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI, 0, stock,
                sImei, sImei2, sMeid, sPhone), "imei regression slot0");
        eq(sImei, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI, 0, null,
                sImei, sImei2, sMeid, sPhone), "imei regression null stock");

        // beta.147 isub classification: exact names only.
        eq(ImeiLogic.ACTION_SUB_LIST,
                ImeiLogic.classifyIsubMethod("getActiveSubscriptionInfoList"),
                "isub classify list");
        eq(ImeiLogic.ACTION_SUB_INFO,
                ImeiLogic.classifyIsubMethod("getActiveSubscriptionInfoForSimSlotIndex"),
                "isub classify info slot");
        eq(ImeiLogic.ACTION_SUB_INFO,
                ImeiLogic.classifyIsubMethod("getActiveSubscriptionInfo"),
                "isub classify info sub");
        eq(ImeiLogic.ACTION_PHONE,
                ImeiLogic.classifyIsubMethod("getPhoneNumber"),
                "isub classify phone number");
        eq(ImeiLogic.ACTION_NONE,
                ImeiLogic.classifyIsubMethod("getAllSubscriptionInfoList"),
                "isub all-list untouched");
        eq(ImeiLogic.ACTION_NONE,
                ImeiLogic.classifyIsubMethod("getActiveSubscriptionInfoCount"),
                "isub count untouched");
        eq(ImeiLogic.ACTION_NONE,
                ImeiLogic.classifyIsubMethod("setDisplayName"),
                "isub setter untouched");
        eq(ImeiLogic.ACTION_PHONE,
                ImeiLogic.classifyIsubMethod("getPhoneNumberFromSim"),
                "isub phone-from-sim covered beta149");
        eq(ImeiLogic.ACTION_NONE, ImeiLogic.classifyIsubMethod(null),
                "isub null untouched");
        eq(ImeiLogic.ARG_NONE,
                ImeiLogic.argKind("getActiveSubscriptionInfoList"),
                "isub list arg none");
        eq(ImeiLogic.ARG_SLOT,
                ImeiLogic.argKind("getActiveSubscriptionInfoForSimSlotIndex"),
                "isub info arg slot");
        eq(ImeiLogic.ARG_SUB,
                ImeiLogic.argKind("getActiveSubscriptionInfo"),
                "isub info arg sub");
        eq(ImeiLogic.ARG_SUB, ImeiLogic.argKind("getPhoneNumber"),
                "isub phone arg sub");
        eq("phone", ImeiLogic.fieldName(ImeiLogic.ACTION_SUB_LIST, 0),
                "field sub list phone");
        eq("phone", ImeiLogic.fieldName(ImeiLogic.ACTION_SUB_INFO, 0),
                "field sub info phone");

        // beta.147 synthesize-only-when-empty decision.
        check(ImeiLogic.shouldSynthesizeSubscription(true, sPhone),
                "synthesize empty+valid phone");
        check(!ImeiLogic.shouldSynthesizeSubscription(false, sPhone),
                "real subscription wins");
        check(!ImeiLogic.shouldSynthesizeSubscription(true, ""),
                "no phone no synthesize");
        check(!ImeiLogic.shouldSynthesizeSubscription(true, null),
                "null phone no synthesize");
        check(!ImeiLogic.shouldSynthesizeSubscription(true, "call-me"),
                "invalid phone no synthesize");
        check(ImeiLogic.shouldSynthesizeForSlot(0, true, sPhone),
                "synthesize slot0");
        check(!ImeiLogic.shouldSynthesizeForSlot(1, true, sPhone),
                "no phantom slot1 subscription");
        check(!ImeiLogic.shouldSynthesizeForSlot(0, false, sPhone),
                "slot0 real subscription wins");
        check(ImeiLogic.shouldSynthesizeForSubId(
                ImeiLogic.SYNTH_SUB_ID, true, sPhone), "synthesize own subId");
        check(!ImeiLogic.shouldSynthesizeForSubId(7, true, sPhone),
                "foreign subId pass-through");
        check(!ImeiLogic.shouldSynthesizeForSubId(-1, true, sPhone),
                "invalid subId pass-through");
        eq("synthesized-subscription",
                ImeiLogic.synthesizeReason(true, sPhone), "reason synthesized");
        eq("pass-through-real-subscription",
                ImeiLogic.synthesizeReason(false, sPhone), "reason real sub");
        eq("pass-through-no-valid-phone",
                ImeiLogic.synthesizeReason(true, ""), "reason no phone");

        // Synthesized subscription fields.
        eq("China Mobile",
                ImeiLogic.subscriptionDisplayName("China Mobile"),
                "display name operator");
        eq("SIM", ImeiLogic.subscriptionDisplayName(""), "display name empty");
        eq("SIM", ImeiLogic.subscriptionDisplayName(null), "display name null");
        eq("SIM", ImeiLogic.subscriptionDisplayName("  \n "),
                "display name control only");
        eq("8986001234567890123",
                ImeiLogic.subscriptionIccId("8986001234567890123"),
                "iccid from sim serial");
        eq("", ImeiLogic.subscriptionIccId("12345"), "iccid short rejected");
        eq("", ImeiLogic.subscriptionIccId("89860012345678901ab"),
                "iccid alpha rejected");
        eq("", ImeiLogic.subscriptionIccId(null), "iccid null empty");
        eq("", ImeiLogic.subscriptionIccId(""), "iccid empty empty");

        // beta.148 exception-fill / slot-index decisions.
        check(ImeiLogic.shouldFillPhoneException(true, sPhone),
                "fill phone exception when synthesized");
        check(!ImeiLogic.shouldFillPhoneException(false, sPhone),
                "real subscription exception passes through");
        check(!ImeiLogic.shouldFillPhoneException(true, ""),
                "no phone no exception fill");
        check(!ImeiLogic.shouldFillPhoneException(true, null),
                "null phone no exception fill");
        eq("exception-fill-synthesized",
                ImeiLogic.phoneExceptionReason(true, sPhone),
                "reason exception fill");
        eq("pass-through-exception-real-subscription",
                ImeiLogic.phoneExceptionReason(false, sPhone),
                "reason exception real sub");
        eq(ImeiLogic.ACTION_SLOT_INDEX,
                ImeiLogic.classifyIsubMethod("getSlotIndex"),
                "isub getSlotIndex classified");
        eq(ImeiLogic.ARG_SUB, ImeiLogic.argKind("getSlotIndex"),
                "isub getSlotIndex arg sub");
        check(ImeiLogic.shouldFillSlotIndex(
                ImeiLogic.SYNTH_SUB_ID, -1, sPhone),
                "fill slot index for synth subId");
        check(!ImeiLogic.shouldFillSlotIndex(
                ImeiLogic.SYNTH_SUB_ID, 0, sPhone),
                "real slot index wins");
        check(!ImeiLogic.shouldFillSlotIndex(7, -1, sPhone),
                "foreign subId slot index pass-through");
        check(!ImeiLogic.shouldFillSlotIndex(
                ImeiLogic.SYNTH_SUB_ID, -1, ""),
                "no phone no slot index fill");

        // beta.149: every number-returning method covered.
        String[] numberMethods = {
            "getPhoneNumber", "getPhoneNumberFromFirstAvailableSource",
            "getLine1Number", "getLine1NumberForSubscriber",
            "getLine1NumberForDisplay", "getMsisdn",
            "getMsisdnForSubscriber", "getNumber",
            "getNumberForSubscriber", "getDisplayNumber",
        };
        for (String m : numberMethods) {
            eq(ImeiLogic.ACTION_PHONE, ImeiLogic.classifyMethod(m),
                    "beta149 classify " + m);
            eq(ImeiLogic.ACTION_PHONE, ImeiLogic.classifyIsubMethod(m),
                    "beta149 isub classify " + m);
            check(ImeiLogic.isNumberMethodName(m),
                    "beta149 number name " + m);
            // Sentinel: number method returns phone sentinel only,
            // never IMEI/MEID sentinels, over empty/null stock.
            eq(sPhone, ImeiLogic.replacement(
                    ImeiLogic.classifyMethod(m), 0, "",
                    sImei, sImei2, sMeid, sPhone),
                    "beta149 sentinel empty " + m);
            eq(sPhone, ImeiLogic.replacement(
                    ImeiLogic.classifyMethod(m), 0, null,
                    sImei, sImei2, sMeid, sPhone),
                    "beta149 sentinel null " + m);
        }
        eq(ImeiLogic.ARG_SUB,
                ImeiLogic.argKind("getPhoneNumberFromFirstAvailableSource"),
                "beta149 arg first-available sub");
        eq(ImeiLogic.ARG_SUB, ImeiLogic.argKind("getMsisdnForSubscriber"),
                "beta149 arg msisdn sub");
        eq(ImeiLogic.ARG_NONE, ImeiLogic.argKind("getMsisdn"),
                "beta149 arg msisdn none");
        eq(ImeiLogic.ARG_NONE, ImeiLogic.argKind("getNumber"),
                "beta149 arg number none");
        // Setters / voicemail / alpha-tag never touched.
        String[] untouched = {
            "setPhoneNumber", "setDisplayNumber", "setLine1NumberForDisplay",
            "getVoiceMailNumber", "getVoiceMailNumberForSubscriber",
            "getLine1AlphaTag", "getLine1AlphaTagForDisplay",
            "getEmergencyNumberList", "getSubscriberIdForSubscriber",
            "getIccSerialNumberForSubscriber",
        };
        for (String m : untouched) {
            eq(ImeiLogic.ACTION_NONE, ImeiLogic.classifyMethod(m),
                    "beta149 untouched " + m);
            eq(ImeiLogic.ACTION_NONE, ImeiLogic.classifyIsubMethod(m),
                    "beta149 isub untouched " + m);
        }
        // Real SIM passthrough vs synthesized/empty fill.
        check(!ImeiLogic.shouldFillPhone("+442071234567", false, sPhone),
                "beta149 real number passthrough");
        eq("pass-through-real-number", ImeiLogic.phoneFillReason(
                "+442071234567", false, sPhone), "beta149 real reason");
        check(ImeiLogic.shouldFillPhone("", false, sPhone),
                "beta149 empty stock fill");
        check(ImeiLogic.shouldFillPhone(null, false, sPhone),
                "beta149 null stock fill");
        eq("fill-empty-stock", ImeiLogic.phoneFillReason("", false, sPhone),
                "beta149 empty reason");
        check(ImeiLogic.shouldFillPhone("+442071234567", true, sPhone),
                "beta149 synthesized active fill");
        eq("fill-synthesized-active", ImeiLogic.phoneFillReason(
                "+442071234567", true, sPhone), "beta149 synth reason");
        check(!ImeiLogic.shouldFillPhone("", true, ""),
                "beta149 no phone no fill");
        check(!ImeiLogic.shouldFillPhone("", false, "call-me"),
                "beta149 invalid phone no fill");
        eq("pass-through-no-valid-phone",
                ImeiLogic.phoneFillReason("", true, ""),
                "beta149 no-phone reason");
        // Exception cases: synthesized fills, real passes.
        check(ImeiLogic.shouldFillPhoneException(true, sPhone),
                "beta149 exception synth fill");
        check(!ImeiLogic.shouldFillPhoneException(false, sPhone),
                "beta149 exception real passthrough");
        // IMEI sentinel regression alongside number coverage.
        eq(sImei, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI, 0, stock,
                sImei, sImei2, sMeid, sPhone), "beta149 imei regression");
        eq(null, ImeiLogic.replacement(ImeiLogic.ACTION_IMEI, 1, null,
                sImei, sImei2, sMeid, sPhone), "beta149 imei slot1 guard");

        System.out.println("ImeiLogicTest: " + checks + " checks, "
                + failures + " failures");
        if (failures > 0) {
            System.exit(1);
        }
    }

    /** 14-digit prefix + the check digit that makes it Luhn-valid. */
    private static String validImeiWithPrefix(String prefix14) {
        for (int d = 0; d <= 9; d++) {
            String candidate = prefix14 + d;
            if (ImeiLogic.isValidImei(candidate)) {
                return candidate;
            }
        }
        throw new IllegalStateException("no check digit for " + prefix14);
    }
}
