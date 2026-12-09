//! What Excel's calculation thread does with its messages while a worksheet function is
//! stopped in the debugger: the XLL's pump ([`crate::xll`]) takes every message from the
//! thread's queue and does what [`while_stopped`] says.
//!
//! With the VBE stopped in a recalculation (dba1 D1 b), Excel paints and answers UI Automation,
//! but keyboard input does nothing: a posted arrow key did not move the selection, typing
//! started no edit, and neither was acted on once the stop ended (Excel's move after the Enter
//! that started the recalculation went one row down from where UI Automation had put the
//! cursor). The mouse wheel did not scroll and was not acted on after F5 either, while a click
//! moved the cell cursor (xll1 X5). So the pump drops keyboard and mouse wheel messages (the
//! horizontal wheel with the vertical one); every other message reaches its window.
//!
//! The XLL's message filter answers the incoming COM calls the pump delivers as
//! [`incoming_call`] says. With the VBE stopped in a recalculation, a call into Excel's object
//! model from another process is answered `SERVERCALL_RETRYLATER` (dba1 D1 a, xll1 X4: reject
//! type 2) while UI Automation still reads the grid's cells (dba1 D1 a, X3, X5). With every
//! incoming call answered `SERVERCALL_RETRYLATER`, UI Automation saw no grid cells, no ribbon
//! button and no status bar text while the XLL was stopped (xll1 X1 5 a, d). So the filter
//! takes the calls on accessibility interfaces (MSAA and UI Automation) that read or select and
//! answers every other one `SERVERCALL_RETRYLATER`: `IDispatch`, Excel's own interfaces, and
//! the accessibility methods that act on Excel's window or workbook (setting a value, invoking,
//! toggling, scrolling, ...: cvr1 finding 10), as Home > Bold's Toggle did nothing and the wheel
//! did not scroll with the VBE stopped (dba1 D1 b, xll1 X5 c). COM delivers asynchronous calls
//! whatever the filter answers; UI Automation's calls are synchronous.
//!
//! Some of UI Automation's calls reach Excel without the filter: with only the filter, the
//! ribbon's Increase Font Size acted while the XLL was stopped (vbe2 X9; the filter's log has
//! no such call). With the VBE stopped Excel's main windows are disabled, so a stop disables
//! them too ([`DisabledWindows`]): Windows gives a disabled window no mouse or keyboard input.
//! It does not stop UI Automation: with the VBE stopped the ribbon's buttons are disabled too,
//! with the XLL stopped they are not, and an Invoke or Toggle made then has changed the sheet
//! after the continue (rvs1 R3; dc-9e3pm).

/// `WM_QUIT`.
pub const WM_QUIT: u32 = 0x0012;
/// `WM_KEYFIRST`: `WM_KEYDOWN`.
pub const WM_KEYFIRST: u32 = 0x0100;
/// `WM_KEYLAST`: `WM_UNICHAR`. The range holds `WM_KEYUP`, `WM_CHAR`, `WM_DEADCHAR` and their
/// `WM_SYS*` forms.
pub const WM_KEYLAST: u32 = 0x0109;
/// `WM_MOUSEWHEEL`.
pub const WM_MOUSEWHEEL: u32 = 0x020A;
/// `WM_MOUSEHWHEEL`.
pub const WM_MOUSEHWHEEL: u32 = 0x020E;

/// What the stopped call's pump does with a message it took from the thread's queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pumped {
    /// Translate and dispatch it to its window.
    Dispatch,
    /// Keyboard and mouse wheel input: drop it, as Excel does while the VBE is stopped in a
    /// recalculation.
    Drop,
    /// `WM_QUIT`: stop pumping and post it again once the stopped call returns.
    Quit,
}

/// What the pump does with `message` while a worksheet function is stopped.
pub fn while_stopped(message: u32) -> Pumped {
    match message {
        WM_QUIT => Pumped::Quit,
        WM_KEYFIRST..=WM_KEYLAST | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => Pumped::Drop,
        _ => Pumped::Dispatch,
    }
}

/// Excel's main windows while a worksheet function is stopped, disabled as all of them are with
/// the VBE stopped in a recalculation (vbe2 X9, rvs1 R3).
#[derive(Debug)]
pub struct DisabledWindows<W>(Option<Vec<W>>);

impl<W> DisabledWindows<W> {
    /// No stop: no window is disabled.
    pub const fn none() -> Self {
        Self(None)
    }
}

impl<W: Copy> DisabledWindows<W> {
    /// The pump's turn in a stop: the first disables the main `windows`. `disable` disables
    /// one and says whether it was enabled.
    pub fn stop(&mut self, windows: impl FnOnce() -> Vec<W>, disable: impl FnMut(W) -> bool) {
        if self.0.is_some() {
            return;
        }
        let (mut windows, mut disable) = (windows(), disable);
        windows.retain(|window| disable(*window));
        self.0 = Some(windows);
    }

    /// The call that stopped returns: `enable`s the windows the stop disabled.
    pub fn resume(&mut self, enable: impl FnMut(W)) {
        self.0.take().into_iter().flatten().for_each(enable);
    }
}

/// What the XLL's message filter answers an incoming COM call while a worksheet function is
/// stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Incoming {
    /// `SERVERCALL_ISHANDLED`: the call runs.
    Handled,
    /// `SERVERCALL_RETRYLATER`: the caller's own filter may retry; without one it gets
    /// `RPC_E_CALL_REJECTED`.
    RetryLater,
}

/// The answer to an incoming call on method `method` (its number in the interface, counting
/// `IUnknown`'s three) of the interface `iid` (`None` when COM gave no interface).
pub fn incoming_call(iid: Option<u128>, method: u16) -> Incoming {
    match iid.and_then(interface) {
        Some((_, _, methods, acting)) if method < *methods && !acting.contains(&method) => {
            Incoming::Handled
        }
        _ => Incoming::RetryLater,
    }
}

/// The name of an interface [`incoming_call`] takes calls on.
pub fn interface_name(iid: u128) -> Option<&'static str> {
    interface(iid).map(|(name, ..)| *name)
}

fn interface(iid: u128) -> Option<&'static Interface> {
    ACCESSIBILITY
        .iter()
        .chain(&REMOTE_UNKNOWN)
        .find(|(_, known, ..)| *known == iid)
}

/// `iid` as registry text, `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}`.
pub fn iid_text(iid: u128) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:04X}-{:012X}}}",
        (iid >> 96) as u32,
        (iid >> 80) as u16,
        (iid >> 64) as u16,
        (iid >> 48) as u16,
        iid as u64 & 0xFFFF_FFFF_FFFF
    )
}

/// An interface the stopped filter takes calls on: its name, IID, number of methods (with
/// those of the interfaces it derives from, `IUnknown`'s three first) and the methods that act
/// on Excel's window or workbook, which wait until the stop ends.
type Interface = (&'static str, u128, u16, &'static [u16]);

/// `IUnknown` (the `windows-core` crate) and the calls a remote client makes for QueryInterface,
/// AddRef and Release on any interface it holds: `IRemUnknown` (RemQueryInterface, RemAddRef,
/// RemRelease: opnums 3 to 5) and `IRemUnknown2` (RemQueryInterface2: 6) ([MS-DCOM] 1.9,
/// Standards Assignments, and 3.1.1.5.6).
#[rustfmt::skip]
const REMOTE_UNKNOWN: [Interface; 3] = [
    ("IUnknown", 0x00000000_0000_0000_c000_000000000046, 3, &[]),
    ("IRemUnknown", 0x00000131_0000_0000_c000_000000000046, 6, &[]),
    ("IRemUnknown2", 0x00000143_0000_0000_c000_000000000046, 7, &[]),
];

/// Interfaces of Win32's `UI.Accessibility` (oleacc.h, UIAutomationCore.h,
/// UIAutomationClient.h), from Microsoft's Win32 metadata as the `windows` crate 0.61 carries
/// it, and the COM interfaces MSAA uses alongside them (IEnumVARIANT for accChildren,
/// IServiceProvider for IAccessibleEx, IOleWindow). Their methods are counted and named from
/// the same metadata. The acting methods (cvr1 finding 10) are those that change a value,
/// invoke, toggle, expand or collapse, scroll, move, resize, rotate, zoom, close or dock a
/// window, change a view, realize an item, show a context menu, set focus, start listening for
/// input, enter help mode, set or clear an annotated property, or call `IDispatch::Invoke`
/// (which reaches `put_accName` and `put_accValue` late-bound). Selection runs: with the VBE
/// stopped, UI Automation's Select moved the cell cursor (dba1 D1 b), while Home > Bold's
/// Toggle did nothing and the wheel did not scroll (dba1 D1 b, xll1 X5 c).
#[rustfmt::skip]
const ACCESSIBILITY: [Interface; 137] = [
    ("IAccIdentity", 0x7852b78d_1cfd_41c1_a615_9c0c85960b5f, 4, &[]),
    ("IAccPropServer", 0x76c0dbbb_15e0_4e7b_b61b_20eeea2001e0, 4, &[]),
    ("IAccPropServices", 0x6e26e776_04f0_495d_80e4_3330352e3169, 18, &[3, 4, 5, 6, 7, 8, 9, 12, 13, 14, 15]),
    ("IAccessible", 0x618736e0_3c3d_11cf_810c_00aa00389b71, 28, &[6, 25, 26, 27]),
    ("IAccessibleEx", 0xf8b80ada_2c44_48d0_89be_5ff23c9cd875, 7, &[]),
    ("IAccessibleHandler", 0x03022430_abc4_11d0_bde2_00aa001a1953, 4, &[]),
    ("IAccessibleHostingElementProviders", 0x33ac331b_943e_4020_b295_db37784974a3, 5, &[]),
    ("IAccessibleWindowlessSite", 0xbf3abd9c_76da_4389_9eb6_1427d25abab7, 7, &[]),
    ("IAnnotationProvider", 0xf95c7e80_bd63_4601_9782_445ebff011fc, 8, &[]),
    ("ICustomNavigationProvider", 0x2062a28a_8c07_4b94_8e12_7037c622aeb8, 4, &[]),
    ("IDockProvider", 0x159bc72c_4ad3_485e_9637_d7052edf0146, 5, &[3]),
    ("IDragProvider", 0x6aa7bbbb_7ff9_497d_904f_d20b897929d8, 7, &[]),
    ("IDropTargetProvider", 0xbae82bfd_358a_481c_85a0_d8b4d90a5d61, 5, &[]),
    ("IExpandCollapseProvider", 0xd847d3a5_cab0_4a98_8c32_ecb45c59ad24, 6, &[3, 4]),
    ("IGridItemProvider", 0xd02541f1_fb81_4d64_ae32_f520f8a6dbd1, 8, &[]),
    ("IGridProvider", 0xb17d6187_0907_464b_a168_0ef17a1572b1, 6, &[]),
    ("IInvokeProvider", 0x54fcb24b_e18e_47a2_b4d3_eccbe77599a2, 4, &[3]),
    ("IItemContainerProvider", 0xe747770b_39ce_4382_ab30_d8fb3f336f24, 4, &[]),
    ("ILegacyIAccessibleProvider", 0xe44c3566_915d_4070_99c6_047bff5a08f5, 17, &[4, 5]),
    ("IMultipleViewProvider", 0x6278cab1_b556_4a1a_b4e0_418acc523201, 7, &[4]),
    ("IObjectModelProvider", 0x3ad86ebd_f5ef_483d_bb18_b1042a475d64, 4, &[]),
    ("IProxyProviderWinEventHandler", 0x89592ad4_f4e0_43d5_a3b6_bad7e111b435, 4, &[]),
    ("IProxyProviderWinEventSink", 0x4fd82b78_a43e_46ac_9803_0a6969c7c183, 6, &[]),
    ("IRangeValueProvider", 0x36dc7aef_33e6_4691_afe1_2be7274b3d33, 10, &[3]),
    ("IRawElementProviderAdviseEvents", 0xa407b27b_0f6d_4427_9292_473c7bf93258, 5, &[]),
    ("IRawElementProviderFragment", 0xf7063da8_8359_439c_9297_bbc5299a7d87, 9, &[7]),
    ("IRawElementProviderFragmentRoot", 0x620ce2a5_ab8f_40a9_86cb_de3c75599b58, 5, &[]),
    ("IRawElementProviderHostingAccessibles", 0x24be0b07_d37d_487a_98cf_a13ed465e9b3, 4, &[]),
    ("IRawElementProviderHwndOverride", 0x1d5df27c_8947_4425_b8d9_79787bb460b8, 4, &[]),
    ("IRawElementProviderSimple", 0xd6dd68d1_86fd_4332_8666_9abedea2d24c, 7, &[]),
    ("IRawElementProviderSimple2", 0xa0a839a9_8da1_4a82_806a_8e0d44e79f56, 8, &[7]),
    ("IRawElementProviderSimple3", 0xfcf5d820_d7ec_4613_bdf6_42a84ce7daaf, 9, &[7]),
    ("IRawElementProviderWindowlessSite", 0x0a2a93cc_bfad_42ac_9b2e_0991fb0d3ea0, 5, &[]),
    ("IScrollItemProvider", 0x2360c714_4bf1_4b26_ba65_9b21316127eb, 4, &[3]),
    ("IScrollProvider", 0xb38b8077_1fc3_42a5_8cae_d40c2215055a, 11, &[3, 4]),
    ("ISelectionItemProvider", 0x2acad808_b2d4_452d_a407_91ff1ad167b2, 8, &[]),
    ("ISelectionProvider", 0xfb8b03af_3bdf_48d4_bd36_1a65793be168, 6, &[]),
    ("ISelectionProvider2", 0x14f68475_ee1c_44f6_a869_d239381f0fe7, 10, &[]),
    ("ISpreadsheetItemProvider", 0xeaed4660_7b3d_4879_a2e6_365ce603f3d0, 6, &[]),
    ("ISpreadsheetProvider", 0x6f6b5d35_5525_4f80_b758_85473832ffc7, 4, &[]),
    ("IStylesProvider", 0x19b6b649_f5d7_4a6d_bdcb_129252be588a, 10, &[]),
    ("ISynchronizedInputProvider", 0x29db1a06_02ce_4cf7_9b42_565d4fab20ee, 5, &[3]),
    ("ITableItemProvider", 0xb9734fa6_771f_4d78_9c90_2517999349cd, 5, &[]),
    ("ITableProvider", 0x9c860395_97b3_490a_b52a_858cc22af166, 6, &[]),
    ("ITextChildProvider", 0x4c2de2b9_c88f_4f88_a111_f1d336b7d1a9, 5, &[]),
    ("ITextEditProvider", 0xea3605b4_3a05_400e_b5f9_4e91b40f6176, 11, &[]),
    ("ITextProvider", 0x3589c92c_63f3_4367_99bb_ada653b77cf2, 9, &[]),
    ("ITextProvider2", 0x0dc5e6ed_3e16_4bf1_8f9a_a979878bc195, 11, &[]),
    ("ITextRangeProvider", 0x5347ad7b_c355_46f8_aff5_909033582f63, 21, &[19]),
    ("ITextRangeProvider2", 0x9bbce42c_1921_4f18_89ca_dba1910a0386, 22, &[19, 21]),
    ("IToggleProvider", 0x56d00bd0_c4f4_433c_a836_1a52a57e0892, 5, &[3]),
    ("ITransformProvider", 0x6829ddc4_4f91_4ffa_b86f_bd3e2987cb4c, 9, &[3, 4, 5]),
    ("ITransformProvider2", 0x4758742f_7ac2_460c_bc48_09fc09308a93, 15, &[3, 4, 5, 9, 14]),
    ("IUIAutomation", 0x30cbe57d_d9d0_452a_ab13_7ac5ac4825ee, 58, &[]),
    ("IUIAutomation2", 0x34723aff_0c9d_49d0_9896_7ab52df8cd8a, 64, &[]),
    ("IUIAutomation3", 0x73d768da_9b51_4b89_936e_c209290973e7, 66, &[]),
    ("IUIAutomation4", 0x1189c02a_05f8_4319_8e21_e817e3db2860, 68, &[]),
    ("IUIAutomation5", 0x25f700c8_d816_4057_a9dc_3cbdee77e256, 70, &[]),
    ("IUIAutomation6", 0xaae072da_29e3_413d_87a7_192dbf81ed10, 79, &[]),
    ("IUIAutomationActiveTextPositionChangedEventHandler", 0xf97933b0_8dae_4496_8997_5ba015fe0d82, 4, &[]),
    ("IUIAutomationAndCondition", 0xa7d0af36_b912_45fe_9855_091ddc174aec, 6, &[]),
    ("IUIAutomationAnnotationPattern", 0x9a175b21_339e_41b1_8e8b_623f6b681098, 13, &[]),
    ("IUIAutomationBoolCondition", 0x1b4e1f2e_75eb_4d0b_8952_5a69988e2307, 4, &[]),
    ("IUIAutomationCacheRequest", 0xb32a92b5_bc25_4078_9c08_d7ee95c48e03, 12, &[]),
    ("IUIAutomationChangesEventHandler", 0x58edca55_2c3e_4980_b1b9_56c17f27a2a0, 4, &[]),
    ("IUIAutomationCondition", 0x352ffba8_0973_437c_a61f_f64cafd81df9, 3, &[]),
    ("IUIAutomationCustomNavigationPattern", 0x01ea217a_1766_47ed_a6cc_acf492854b1f, 4, &[]),
    ("IUIAutomationDockPattern", 0xfde5ef97_1464_48f6_90bf_43d0948e86ec, 6, &[3]),
    ("IUIAutomationDragPattern", 0x1dc7b570_1f54_4bad_bcda_d36a722fb7bd, 11, &[]),
    ("IUIAutomationDropTargetPattern", 0x69a095f7_eee4_430e_a46b_fb73b1ae39a5, 7, &[]),
    ("IUIAutomationElement", 0xd22108aa_8ac5_49a5_837b_37bbb3d7591e, 85, &[3]),
    ("IUIAutomationElement2", 0x6749c683_f70d_4487_a698_5f79d55290d6, 91, &[3]),
    ("IUIAutomationElement3", 0x8471df34_aee0_4a01_a7de_7db9af12c296, 94, &[3, 91]),
    ("IUIAutomationElement4", 0x3b6e233c_52fb_4063_a4c9_77c075c2a06b, 104, &[3, 91]),
    ("IUIAutomationElement5", 0x98141c1d_0d0e_4175_bbe2_6bff455842a7, 108, &[3, 91]),
    ("IUIAutomationElement6", 0x4780d450_8bca_4977_afa5_a4a517f555e3, 110, &[3, 91]),
    ("IUIAutomationElement7", 0x204e8572_cfc3_4c11_b0c8_7da7420750b7, 115, &[3, 91]),
    ("IUIAutomationElement8", 0x8c60217d_5411_4cde_bcc0_1ceda223830c, 117, &[3, 91]),
    ("IUIAutomationElement9", 0x39325fac_039d_440e_a3a3_5eb81a5cecc3, 119, &[3, 91]),
    ("IUIAutomationElementArray", 0x14314595_b4bc_4055_95f2_58f2e42c9855, 5, &[]),
    ("IUIAutomationEventHandler", 0x146c3c17_f12e_4e22_8c27_f894b9b79c69, 4, &[]),
    ("IUIAutomationEventHandlerGroup", 0xc9ee12f2_c13b_4408_997c_639914377f4e, 10, &[]),
    ("IUIAutomationExpandCollapsePattern", 0x619be086_1f4e_4ee4_bafa_210128738730, 7, &[3, 4]),
    ("IUIAutomationFocusChangedEventHandler", 0xc270f6b5_5c69_4290_9745_7a7f97169468, 4, &[]),
    ("IUIAutomationGridItemPattern", 0x78f8ef57_66c3_4e09_bd7c_e79b2004894d, 13, &[]),
    ("IUIAutomationGridPattern", 0x414c3cdc_856b_4f5b_8538_3131c6302550, 8, &[]),
    ("IUIAutomationInvokePattern", 0xfb377fbe_8ea6_46d5_9c73_6499642d3059, 4, &[3]),
    ("IUIAutomationItemContainerPattern", 0xc690fdb2_27a8_423c_812d_429773c9084e, 4, &[]),
    ("IUIAutomationLegacyIAccessiblePattern", 0x828055ad_355b_4435_86d5_3b51c14a9b1b, 27, &[4, 5]),
    ("IUIAutomationMultipleViewPattern", 0x8d253c91_1dc5_4bb5_b18f_ade16fa495e8, 9, &[4]),
    ("IUIAutomationNotCondition", 0xf528b657_847b_498c_8896_d52b565407a1, 4, &[]),
    ("IUIAutomationNotificationEventHandler", 0xc7cb2637_e6c2_4d0c_85de_4948c02175c7, 4, &[]),
    ("IUIAutomationObjectModelPattern", 0x71c284b3_c14d_4d14_981e_19751b0d756d, 4, &[]),
    ("IUIAutomationOrCondition", 0x8753f032_3db1_47b5_a1fc_6e34a266c712, 6, &[]),
    ("IUIAutomationPatternHandler", 0xd97022f3_a947_465e_8b2a_ac4315fa54e8, 5, &[]),
    ("IUIAutomationPatternInstance", 0xc03a7fe4_9431_409f_bed8_ae7c2299bc8d, 5, &[]),
    ("IUIAutomationPropertyChangedEventHandler", 0x40cd37d4_c756_4b0c_8c6f_bddfeeb13b50, 4, &[]),
    ("IUIAutomationPropertyCondition", 0x99ebf2cb_5578_4267_9ad4_afd6ea77e94b, 6, &[]),
    ("IUIAutomationProxyFactory", 0x85b94ecd_849d_42b6_b94d_d6db23fdf5a4, 5, &[]),
    ("IUIAutomationProxyFactoryEntry", 0xd50e472e_b64b_490c_bca1_d30696f9f289, 16, &[]),
    ("IUIAutomationProxyFactoryMapping", 0x09e31e18_872d_4873_93d1_1e541ec133fd, 12, &[]),
    ("IUIAutomationRangeValuePattern", 0x59213f4f_7346_49e5_b120_80555987a148, 16, &[3]),
    ("IUIAutomationRegistrar", 0x8609c4ec_4a1a_4d88_a357_5a66e060e1cf, 6, &[]),
    ("IUIAutomationScrollItemPattern", 0xb488300f_d015_4f19_9c29_bb595e3645ef, 4, &[3]),
    ("IUIAutomationScrollPattern", 0x88f4d42a_e881_459d_a77c_73bbbb7e02dc, 17, &[3, 4]),
    ("IUIAutomationSelectionItemPattern", 0xa8efa66a_0fda_421a_9194_38021f3578ea, 10, &[]),
    ("IUIAutomationSelectionPattern", 0x5ed5202e_b2ac_47a6_b638_4b0bf140d78e, 9, &[]),
    ("IUIAutomationSelectionPattern2", 0x0532bfae_c011_4e32_a343_6d642d798555, 17, &[]),
    ("IUIAutomationSpreadsheetItemPattern", 0x7d4fb86c_8d34_40e1_8e83_62c15204e335, 9, &[]),
    ("IUIAutomationSpreadsheetPattern", 0x7517a7c8_faae_4de9_9f08_29b91e8595c1, 4, &[]),
    ("IUIAutomationStructureChangedEventHandler", 0xe81d1b4e_11c5_42f8_9754_e7036c79f054, 4, &[]),
    ("IUIAutomationStylesPattern", 0x85b5f0a2_bd79_484a_ad2b_388c9838d5fb, 19, &[]),
    ("IUIAutomationSynchronizedInputPattern", 0x2233be0b_afb7_448b_9fda_3b378aa5eae1, 5, &[3]),
    ("IUIAutomationTableItemPattern", 0x0b964eb3_ef2e_4464_9c79_61d61737a27e, 7, &[]),
    ("IUIAutomationTablePattern", 0x620e691c_ea96_4710_a850_754b24ce2417, 9, &[]),
    ("IUIAutomationTextChildPattern", 0x6552b038_ae05_40c8_abfd_aa08352aab86, 5, &[]),
    ("IUIAutomationTextEditPattern", 0x17e21576_996c_4870_99d9_bff323380c06, 11, &[]),
    ("IUIAutomationTextEditTextChangedEventHandler", 0x92faa680_e704_4156_931a_e32d5bb38f3f, 4, &[]),
    ("IUIAutomationTextPattern", 0x32eba289_3583_42c9_9c59_3b6d9a1e9b6a, 9, &[]),
    ("IUIAutomationTextPattern2", 0x506a921a_fcc9_409f_b23b_37eb74106872, 11, &[]),
    ("IUIAutomationTextRange", 0xa543cc6a_f4ae_494b_8239_c814481187a8, 21, &[19]),
    ("IUIAutomationTextRange2", 0xbb9b40e0_5e04_46bd_9be0_4b601b9afad4, 22, &[19, 21]),
    ("IUIAutomationTextRange3", 0x6a315d69_5512_4c2e_85f0_53fce6dd4bc2, 25, &[19, 21]),
    ("IUIAutomationTextRangeArray", 0xce4ae76a_e717_4c98_81ea_47371d028eb6, 5, &[]),
    ("IUIAutomationTogglePattern", 0x94cf8058_9b8d_4ab9_8bfd_4cd0a33c8c70, 6, &[3]),
    ("IUIAutomationTransformPattern", 0xa9b55844_a55d_4ef0_926d_569c16ff89bb, 12, &[3, 4, 5]),
    ("IUIAutomationTransformPattern2", 0x6d74d017_6ecb_4381_b38b_3c17a48ff1c2, 22, &[3, 4, 5, 12, 13]),
    ("IUIAutomationTreeWalker", 0x4042c624_389c_4afc_a630_9df854a541fc, 16, &[]),
    ("IUIAutomationValuePattern", 0xa94cd8b1_0844_4cd6_9d2d_640537ab39e9, 8, &[3]),
    ("IUIAutomationVirtualizedItemPattern", 0x6ba3d7a6_04cf_4f11_8793_a8d1cde9969f, 4, &[3]),
    ("IUIAutomationWindowPattern", 0x0faef453_9208_43ef_bbb2_3b485177864f, 18, &[3, 5]),
    ("IValueProvider", 0xc7935180_6fb3_4201_b174_7df73adbf64a, 6, &[3]),
    ("IVirtualizedItemProvider", 0xcb98b665_2d35_4fac_ad35_f3c60d0c0b8b, 4, &[3]),
    ("IWindowProvider", 0x987df77b_db06_4d77_8f8a_86a9c3bb90b9, 12, &[3, 4]),
    ("IEnumVARIANT", 0x00020404_0000_0000_c000_000000000046, 7, &[]),
    ("IServiceProvider", 0x6d5140c1_7436_11ce_8034_00aa006009fa, 4, &[]),
    ("IOleWindow", 0x00000114_0000_0000_c000_000000000046, 5, &[4]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_input_is_dropped_while_a_worksheet_function_is_stopped() {
        // WM_KEYDOWN, WM_KEYUP, WM_CHAR, WM_SYSKEYDOWN, WM_SYSCHAR, WM_UNICHAR (winuser.h).
        for message in [0x0100, 0x0101, 0x0102, 0x0104, 0x0106, 0x0109] {
            assert_eq!(while_stopped(message), Pumped::Drop, "{message:#06x}");
        }
    }

    #[test]
    fn the_mouse_wheel_is_dropped_while_a_worksheet_function_is_stopped() {
        // WM_MOUSEWHEEL (xll1 X5 c: ignored with the VBE stopped, and not acted on after F5),
        // WM_MOUSEHWHEEL.
        for message in [0x020A, 0x020E] {
            assert_eq!(while_stopped(message), Pumped::Drop, "{message:#06x}");
        }
    }

    #[test]
    fn painting_timers_mouse_and_posted_calls_reach_their_windows() {
        // WM_PAINT, WM_TIMER, WM_LBUTTONDOWN, WM_GETOBJECT, WM_USER, WM_APP + 0x0C5A (the
        // agent's wake-up), WM_NCLBUTTONDOWN.
        for message in [0x000F, 0x0113, 0x0201, 0x003D, 0x0400, 0x8C5A, 0x00A1] {
            assert_eq!(while_stopped(message), Pumped::Dispatch, "{message:#06x}");
        }
        assert_eq!(while_stopped(0x0012), Pumped::Quit);
    }

    const IACCESSIBLE: u128 = 0x618736e0_3c3d_11cf_810c_00aa00389b71;
    const IVALUEPROVIDER: u128 = 0xc7935180_6fb3_4201_b174_7df73adbf64a;

    #[test]
    fn accessibility_calls_run_while_a_worksheet_function_is_stopped() {
        // IAccessible get_accName, IEnumVARIANT Next, IRawElementProviderSimple
        // GetPropertyValue, IGridItemProvider Row, IRemUnknown2 RemQueryInterface2 (a remote
        // QueryInterface), IValueProvider Value, ITextRangeProvider Move (a text range, not a
        // window), and selection: ISelectionItemProvider Select and IAccessible accSelect (the
        // VBE's stop: UI Automation's Select moved the cell cursor, dba1 D1 b).
        for (iid, method) in [
            (IACCESSIBLE, 10),
            (0x00020404_0000_0000_c000_000000000046, 3),
            (0xd6dd68d1_86fd_4332_8666_9abedea2d24c, 5),
            (0xd02541f1_fb81_4d64_ae32_f520f8a6dbd1, 3),
            (0x00000143_0000_0000_c000_000000000046, 6),
            (IVALUEPROVIDER, 4),
            (0x5347ad7b_c355_46f8_aff5_909033582f63, 13),
            (0x2acad808_b2d4_452d_a407_91ff1ad167b2, 3),
            (IACCESSIBLE, 21),
        ] {
            assert_eq!(
                incoming_call(Some(iid), method),
                Incoming::Handled,
                "{} method {method}",
                iid_text(iid)
            );
        }
    }

    /// vbe2 X9, rvs1 R3: with the VBE stopped in a recalculation Excel's main windows are
    /// disabled. A stop disables the main windows that are enabled, once however often the
    /// pump runs, and the call that stopped enables those again: not one Excel had disabled
    /// itself. The next stop disables them again.
    #[test]
    fn a_stop_disables_excels_main_windows_until_its_call_returns() {
        use std::cell::RefCell;
        // Each window and whether it is enabled; the third is one Excel disabled (a dialog's).
        let windows = RefCell::new(vec![(1, true), (2, true), (3, false)]);
        let enable = |window: i32, enabled: bool| {
            let mut windows = windows.borrow_mut();
            let found = windows.iter_mut().find(|(own, _)| *own == window).unwrap();
            std::mem::replace(&mut found.1, enabled)
        };
        let mut stopped = DisabledWindows::none();
        for _ in 0..2 {
            for _pump in 0..3 {
                stopped.stop(|| vec![1, 2, 3], |window| enable(window, false));
                assert_eq!(*windows.borrow(), [(1, false), (2, false), (3, false)]);
            }
            stopped.resume(|window| {
                enable(window, true);
            });
            assert_eq!(*windows.borrow(), [(1, true), (2, true), (3, false)]);
        }
        // A call that never stopped enables nothing.
        stopped.resume(|_| panic!("no window was disabled"));
    }

    /// cvr1 finding 10: a call that acts on Excel's window or workbook through an
    /// accessibility interface waits until the stop ends, as the object model's calls do.
    #[test]
    fn accessibility_calls_that_act_wait_until_the_stop_ends() {
        // IValueProvider SetValue, IInvokeProvider Invoke, IToggleProvider Toggle (the VBE's
        // stop: Home > Bold did nothing, dba1 D1 b), IAccessible IDispatch::Invoke,
        // accDoDefaultAction and put_accValue, ILegacyIAccessibleProvider DoDefaultAction and
        // SetValue, IScrollProvider Scroll (the wheel did not scroll, xll1 X5 c),
        // IExpandCollapseProvider Expand, ITransformProvider Move, IRawElementProviderFragment
        // SetFocus, and a method IValueProvider does not have.
        for (iid, method) in [
            (IVALUEPROVIDER, 3),
            (0x54fcb24b_e18e_47a2_b4d3_eccbe77599a2, 3),
            (0x56d00bd0_c4f4_433c_a836_1a52a57e0892, 3),
            (IACCESSIBLE, 6),
            (IACCESSIBLE, 25),
            (IACCESSIBLE, 27),
            (0xe44c3566_915d_4070_99c6_047bff5a08f5, 4),
            (0xe44c3566_915d_4070_99c6_047bff5a08f5, 5),
            (0xb38b8077_1fc3_42a5_8cae_d40c2215055a, 3),
            (0xd847d3a5_cab0_4a98_8c32_ecb45c59ad24, 3),
            (0x6829ddc4_4f91_4ffa_b86f_bd3e2987cb4c, 3),
            (0xf7063da8_8359_439c_9297_bbc5299a7d87, 7),
            (IVALUEPROVIDER, 6),
        ] {
            assert_eq!(
                incoming_call(Some(iid), method),
                Incoming::RetryLater,
                "{} method {method}",
                iid_text(iid)
            );
        }
    }

    #[test]
    fn object_model_calls_wait_until_the_stop_ends() {
        // IDispatch (a late-bound client: dba1 D1 a, xll1 X4), Excel's _Application and
        // Range, IDataObject, and a call COM gave no interface for.
        for iid in [
            0x00020400_0000_0000_c000_000000000046,
            0x000208d5_0000_0000_c000_000000000046,
            0x00020846_0000_0000_c000_000000000046,
            0x0000010e_0000_0000_c000_000000000046,
        ] {
            assert_eq!(
                incoming_call(Some(iid), 7),
                Incoming::RetryLater,
                "{}",
                iid_text(iid)
            );
        }
        assert_eq!(incoming_call(None, 0), Incoming::RetryLater);
        assert_eq!(
            iid_text(0x00020400_0000_0000_c000_000000000046),
            "{00020400-0000-0000-C000-000000000046}"
        );
        assert_eq!(interface_name(IACCESSIBLE), Some("IAccessible"));
    }
}
