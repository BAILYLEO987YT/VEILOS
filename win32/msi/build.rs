// No C runtime: our own entry point, nothing linked by default. Programs
// import msi.dll by number, so each function has the number Windows gives it.
fn main() {
    println!("cargo:rustc-cdylib-link-arg=/NODEFAULTLIB");
    println!("cargo:rustc-cdylib-link-arg=/ENTRY:DllMain");
    // Its own preferred base (win32/build.sh lists them all): the same
    // address in every process, as Windows' system DLLs are.
    println!("cargo:rustc-cdylib-link-arg=/BASE:0x7e0067000000");
    for (name, ordinal) in [
        ("MsiCloseAllHandles", 7), ("MsiCloseHandle", 8), ("MsiConfigureProductA", 15), ("MsiConfigureProductW", 16), ("MsiCreateRecord", 17),
        ("MsiDatabaseCommit", 20), ("MsiDatabaseGetPrimaryKeysA", 25), ("MsiDatabaseGetPrimaryKeysW", 26), ("MsiDatabaseOpenViewA", 31),
        ("MsiDatabaseOpenViewW", 32), ("MsiDoActionA", 33), ("MsiDoActionW", 34), ("MsiEnumFeaturesA", 42), ("MsiEnumFeaturesW", 43),
        ("MsiEnumProductsA", 44), ("MsiEnumProductsW", 45), ("MsiEvaluateConditionA", 46), ("MsiEvaluateConditionW", 47),
        ("MsiGetActiveDatabase", 49), ("MsiGetComponentStateA", 50), ("MsiGetComponentStateW", 51), ("MsiGetDatabaseState", 52),
        ("MsiGetFeatureStateA", 57), ("MsiGetFeatureStateW", 58), ("MsiGetLanguage", 63), ("MsiGetMode", 64), ("MsiGetProductCodeA", 65),
        ("MsiGetProductCodeW", 66), ("MsiGetProductInfoA", 67), ("MsiGetProductInfoW", 70), ("MsiGetPropertyA", 73), ("MsiGetPropertyW", 74),
        ("MsiGetSourcePathA", 75), ("MsiGetSourcePathW", 76), ("MsiGetSummaryInformationA", 77), ("MsiGetSummaryInformationW", 78),
        ("MsiGetTargetPathA", 79), ("MsiGetTargetPathW", 80), ("MsiInstallProductA", 87), ("MsiInstallProductW", 88), ("MsiLocateComponentA", 89),
        ("MsiLocateComponentW", 90), ("MsiOpenDatabaseA", 91), ("MsiOpenDatabaseW", 92), ("MsiOpenPackageA", 93), ("MsiOpenPackageW", 94),
        ("MsiProcessMessage", 103), ("MsiQueryFeatureStateA", 110), ("MsiQueryFeatureStateW", 111), ("MsiQueryProductStateA", 112),
        ("MsiQueryProductStateW", 113), ("MsiRecordDataSize", 114), ("MsiRecordGetFieldCount", 115), ("MsiRecordGetInteger", 116),
        ("MsiRecordGetStringA", 117), ("MsiRecordGetStringW", 118), ("MsiRecordIsNull", 119), ("MsiRecordReadStream", 120),
        ("MsiRecordSetInteger", 121), ("MsiRecordSetStringA", 124), ("MsiRecordSetStringW", 125), ("MsiReinstallProductA", 130),
        ("MsiReinstallProductW", 131), ("MsiSequenceA", 132), ("MsiSequenceW", 133), ("MsiSetComponentStateA", 134), ("MsiSetComponentStateW", 135),
        ("MsiSetExternalUIA", 136), ("MsiSetExternalUIW", 137), ("MsiSetFeatureStateA", 138), ("MsiSetFeatureStateW", 139),
        ("MsiSetInstallLevel", 140), ("MsiSetInternalUI", 141), ("MsiSetMode", 143), ("MsiSetPropertyA", 144), ("MsiSetPropertyW", 145),
        ("MsiSetTargetPathA", 146), ("MsiSetTargetPathW", 147), ("MsiSummaryInfoGetPropertyA", 148), ("MsiSummaryInfoGetPropertyW", 150),
        ("MsiVerifyPackageA", 156), ("MsiVerifyPackageW", 157), ("MsiViewClose", 158), ("MsiViewExecute", 159), ("MsiViewFetch", 160),
        ("MsiViewGetErrorA", 161), ("MsiViewGetErrorW", 162), ("MsiViewModify", 163), ("MsiDatabaseIsTablePersistentA", 164),
        ("MsiDatabaseIsTablePersistentW", 165), ("MsiViewGetColumnInfo", 166), ("MsiRecordClearData", 167), ("MsiEnableLogA", 168),
        ("MsiEnableLogW", 169), ("MsiFormatRecordA", 170), ("MsiFormatRecordW", 171), ("MsiGetComponentPathA", 172), ("MsiGetComponentPathW", 173),
        ("MsiConfigureProductExA", 189), ("MsiConfigureProductExW", 190), ("MsiGetFileVersionA", 194), ("MsiGetFileVersionW", 195),
        ("MsiEnumRelatedProductsA", 204), ("MsiEnumRelatedProductsW", 205), ("MsiIsProductElevatedA", 214), ("MsiIsProductElevatedW", 215),
        ("MsiOpenPackageExA", 231), ("MsiOpenPackageExW", 232), ("MsiEnumProductsExA", 245), ("MsiEnumProductsExW", 246),
        ("MsiGetProductInfoExA", 247), ("MsiGetProductInfoExW", 248), ("MsiSetExternalUIRecord", 281),
    ] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{ordinal}");
    }
    // Not offered: patches, transforms, advertising, changing a database.
    for (name, ordinal) in [
        ("MsiAdvertiseProductA", 5), ("MsiAdvertiseProductW", 6), ("MsiCollectUserInfoA", 9), ("MsiCollectUserInfoW", 10),
        ("MsiConfigureFeatureA", 11), ("MsiConfigureFeatureFromDescriptorA", 12), ("MsiConfigureFeatureFromDescriptorW", 13),
        ("MsiConfigureFeatureW", 14), ("MsiDatabaseApplyTransformA", 18), ("MsiDatabaseApplyTransformW", 19), ("MsiDatabaseExportA", 21),
        ("MsiDatabaseExportW", 22), ("MsiDatabaseGenerateTransformA", 23), ("MsiDatabaseGenerateTransformW", 24), ("MsiDatabaseImportA", 27),
        ("MsiDatabaseImportW", 28), ("MsiDatabaseMergeA", 29), ("MsiDatabaseMergeW", 30), ("MsiEnableUIPreview", 35), ("MsiEnumClientsA", 36),
        ("MsiEnumClientsW", 37), ("MsiEnumComponentQualifiersA", 38), ("MsiEnumComponentQualifiersW", 39), ("MsiEnumComponentsA", 40),
        ("MsiEnumComponentsW", 41), ("MsiGetFeatureCostA", 53), ("MsiGetFeatureCostW", 54), ("MsiGetFeatureInfoA", 55), ("MsiGetFeatureInfoW", 56),
        ("MsiGetFeatureUsageA", 59), ("MsiGetFeatureUsageW", 60), ("MsiGetFeatureValidStatesA", 61), ("MsiGetFeatureValidStatesW", 62),
        ("MsiGetProductInfoFromScriptA", 68), ("MsiGetProductInfoFromScriptW", 69), ("MsiGetProductPropertyA", 71), ("MsiGetProductPropertyW", 72),
        ("MsiGetUserInfoA", 81), ("MsiGetUserInfoW", 82), ("MsiInstallMissingComponentA", 83), ("MsiInstallMissingComponentW", 84),
        ("MsiInstallMissingFileA", 85), ("MsiInstallMissingFileW", 86), ("MsiOpenProductA", 95), ("MsiOpenProductW", 96),
        ("MsiPreviewBillboardA", 97), ("MsiPreviewBillboardW", 98), ("MsiPreviewDialogA", 99), ("MsiPreviewDialogW", 100),
        ("MsiProcessAdvertiseScriptA", 101), ("MsiProcessAdvertiseScriptW", 102), ("MsiProvideComponentA", 104),
        ("MsiProvideComponentFromDescriptorA", 105), ("MsiProvideComponentFromDescriptorW", 106), ("MsiProvideComponentW", 107),
        ("MsiProvideQualifiedComponentA", 108), ("MsiProvideQualifiedComponentW", 109), ("MsiRecordSetStreamA", 122), ("MsiRecordSetStreamW", 123),
        ("MsiReinstallFeatureA", 126), ("MsiReinstallFeatureFromDescriptorA", 127), ("MsiReinstallFeatureFromDescriptorW", 128),
        ("MsiReinstallFeatureW", 129), ("MsiVerifyDiskSpace", 142), ("MsiSummaryInfoGetPropertyCount", 149), ("MsiSummaryInfoPersist", 151),
        ("MsiSummaryInfoSetPropertyA", 152), ("MsiSummaryInfoSetPropertyW", 153), ("MsiUseFeatureA", 154), ("MsiUseFeatureW", 155),
        ("MsiApplyPatchA", 174), ("MsiApplyPatchW", 175), ("MsiAdvertiseScriptA", 176), ("MsiAdvertiseScriptW", 177), ("MsiGetPatchInfoA", 178),
        ("MsiGetPatchInfoW", 179), ("MsiGetProductCodeFromPackageCodeA", 183), ("MsiGetProductCodeFromPackageCodeW", 184),
        ("MsiCreateTransformSummaryInfoA", 185), ("MsiCreateTransformSummaryInfoW", 186), ("MsiQueryFeatureStateFromDescriptorA", 187),
        ("MsiQueryFeatureStateFromDescriptorW", 188), ("MsiInvalidateFeatureCache", 191), ("MsiUseFeatureExA", 192), ("MsiUseFeatureExW", 193),
        ("MsiLoadStringA", 196), ("MsiLoadStringW", 197), ("MsiMessageBoxA", 198), ("MsiMessageBoxW", 199), ("MsiDecomposeDescriptorA", 200),
        ("MsiDecomposeDescriptorW", 201), ("MsiProvideQualifiedComponentExA", 202), ("MsiProvideQualifiedComponentExW", 203),
        ("MsiSetFeatureAttributesA", 206), ("MsiSetFeatureAttributesW", 207), ("MsiSourceListClearAllA", 208), ("MsiSourceListClearAllW", 209),
        ("MsiSourceListAddSourceA", 210), ("MsiSourceListAddSourceW", 211), ("MsiSourceListForceResolutionA", 212),
        ("MsiSourceListForceResolutionW", 213), ("MsiGetShortcutTargetA", 216), ("MsiGetShortcutTargetW", 217), ("MsiGetFileHashA", 218),
        ("MsiGetFileHashW", 219), ("MsiEnumComponentCostsA", 220), ("MsiEnumComponentCostsW", 221), ("MsiCreateAndVerifyInstallerDirectory", 222),
        ("MsiGetFileSignatureInformationA", 223), ("MsiGetFileSignatureInformationW", 224), ("MsiProvideAssemblyA", 225),
        ("MsiProvideAssemblyW", 226), ("MsiAdvertiseProductExA", 227), ("MsiAdvertiseProductExW", 228), ("MsiNotifySidChangeA", 229),
        ("MsiNotifySidChangeW", 230), ("MsiDeleteUserDataA", 233), ("MsiDeleteUserDataW", 234), ("MsiRemovePatchesA", 237),
        ("MsiRemovePatchesW", 238), ("MsiApplyMultiplePatchesA", 239), ("MsiApplyMultiplePatchesW", 240), ("MsiExtractPatchXMLDataA", 241),
        ("MsiExtractPatchXMLDataW", 242), ("MsiGetPatchInfoExA", 243), ("MsiGetPatchInfoExW", 244), ("MsiQueryComponentStateA", 249),
        ("MsiQueryComponentStateW", 250), ("MsiQueryFeatureStateExA", 251), ("MsiQueryFeatureStateExW", 252), ("MsiDeterminePatchSequenceA", 253),
        ("MsiDeterminePatchSequenceW", 254), ("MsiSourceListAddSourceExA", 255), ("MsiSourceListAddSourceExW", 256),
        ("MsiSourceListClearSourceA", 257), ("MsiSourceListClearSourceW", 258), ("MsiSourceListClearAllExA", 259), ("MsiSourceListClearAllExW", 260),
        ("MsiSourceListForceResolutionExA", 261), ("MsiSourceListForceResolutionExW", 262), ("MsiSourceListGetInfoA", 265),
        ("MsiSourceListGetInfoW", 266), ("MsiSourceListSetInfoA", 267), ("MsiSourceListSetInfoW", 268), ("MsiSourceListAddMediaDiskA", 273),
        ("MsiSourceListAddMediaDiskW", 274), ("MsiSourceListClearMediaDiskA", 275), ("MsiSourceListClearMediaDiskW", 276),
        ("MsiDetermineApplicablePatchesA", 277), ("MsiDetermineApplicablePatchesW", 278), ("MsiMessageBoxExA", 279), ("MsiMessageBoxExW", 280),
        ("MsiGetPatchFileListA", 282), ("MsiGetPatchFileListW", 283), ("MsiBeginTransactionA", 284), ("MsiBeginTransactionW", 285),
        ("MsiEndTransaction", 286), ("MsiJoinTransaction", 287), ("MsiSetOfflineContextW", 288), ("MsiEnumComponentsExA", 289),
        ("MsiEnumComponentsExW", 290), ("MsiEnumClientsExA", 291), ("MsiEnumClientsExW", 292), ("MsiGetComponentPathExA", 293),
        ("MsiGetComponentPathExW", 294),
    ] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name}=VeilMsiFailed,@{ordinal}");
    }
    // Lists with nothing in them.
    for (name, ordinal) in [
        ("MsiEnumPatchesA", 180), ("MsiEnumPatchesW", 181), ("MsiSourceListEnumSourcesA", 263), ("MsiSourceListEnumSourcesW", 264),
        ("MsiEnumPatchesExA", 269), ("MsiEnumPatchesExW", 270), ("MsiSourceListEnumMediaDisksA", 271), ("MsiSourceListEnumMediaDisksW", 272),
    ] {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name}=VeilMsiNoMore,@{ordinal}");
    }
    println!("cargo:rustc-cdylib-link-arg=/EXPORT:MsiGetLastErrorRecord=VeilMsiNothing,@48");
}
