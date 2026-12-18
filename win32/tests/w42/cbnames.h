// Generated from the WDK 10.0.26100 headers: the callback tables' members, in order.

static const char *const g_kt_names[] = {
    "pfnAllocateCb", "pfnDeallocateCb", "pfnSetPriorityCb", "pfnQueryResidencyCb",
    "pfnSetDisplayModeCb", "pfnPresentCb", "pfnRenderCb", "pfnLockCb",
    "pfnUnlockCb", "pfnEscapeCb", "pfnCreateOverlayCb", "pfnUpdateOverlayCb",
    "pfnFlipOverlayCb", "pfnDestroyOverlayCb", "pfnCreateContextCb", "pfnDestroyContextCb",
    "pfnCreateSynchronizationObjectCb", "pfnDestroySynchronizationObjectCb", "pfnWaitForSynchronizationObjectCb", "pfnSignalSynchronizationObjectCb",
    "pfnSetAsyncCallbacksCb", "pfnSetDisplayPrivateDriverFormatCb", "pfnOfferAllocationsCb", "pfnReclaimAllocationsCb",
    "pfnCreateSynchronizationObject2Cb", "pfnWaitForSynchronizationObject2Cb", "pfnSignalSynchronizationObject2Cb", "pfnPresentMultiPlaneOverlayCb",
    "pfnLogUMDMarkerCb", "pfnMakeResidentCb", "pfnEvictCb", "pfnWaitForSynchronizationObjectFromCpuCb",
    "pfnSignalSynchronizationObjectFromCpuCb", "pfnWaitForSynchronizationObjectFromGpuCb", "pfnSignalSynchronizationObjectFromGpuCb", "pfnCreatePagingQueueCb",
    "pfnDestroyPagingQueueCb", "pfnLock2Cb", "pfnUnlock2Cb", "pfnInvalidateCacheCb",
    "pfnReserveGpuVirtualAddressCb", "pfnMapGpuVirtualAddressCb", "pfnFreeGpuVirtualAddressCb", "pfnUpdateGpuVirtualAddressCb",
    "pfnCreateContextVirtualCb", "pfnSubmitCommandCb", "pfnDeallocate2Cb", "pfnSignalSynchronizationObjectFromGpu2Cb",
    "pfnReclaimAllocations2Cb", "pfnGetResourcePresentPrivateDriverDataCb", "pfnUpdateAllocationPropertyCb", "pfnOfferAllocations2Cb",
    "pfnReclaimAllocations3Cb", "pfnAcquireResourceCb", "pfnReleaseResourceCb", "pfnCreateHwContextCb",
    "pfnDestroyHwContextCb", "pfnCreateHwQueueCb", "pfnDestroyHwQueueCb", "pfnSubmitCommandToHwQueueCb",
    "pfnSubmitWaitForSyncObjectsToHwQueueCb", "pfnSubmitSignalSyncObjectsToHwQueueCb", "pfnSubmitPresentBltToHwQueueCb", "pfnSubmitPresentToHwQueueCb",
    "pfnSubmitHistorySequenceCb",
};

static const char *const g_core_names[] = {
    "pfnSetErrorCb", "pfnStateVsConstBufCb", "pfnStatePsSrvCb", "pfnStatePsShaderCb",
    "pfnStatePsSamplerCb", "pfnStateVsShaderCb", "pfnStatePsConstBufCb", "pfnStateIaInputLayoutCb",
    "pfnStateIaVertexBufCb", "pfnStateIaIndexBufCb", "pfnStateGsConstBufCb", "pfnStateGsShaderCb",
    "pfnStateIaPrimitiveTopologyCb", "pfnStateVsSrvCb", "pfnStateVsSamplerCb", "pfnStateGsSrvCb",
    "pfnStateGsSamplerCb", "pfnStateOmRenderTargetsCb", "pfnStateOmBlendStateCb", "pfnStateOmDepthStateCb",
    "pfnStateRsRastStateCb", "pfnStateSoTargetsCb", "pfnStateRsViewportsCb", "pfnStateRsScissorCb",
    "pfnDisableDeferredStagingResourceDestruction", "pfnStateTextFilterSizeCb", "pfnStateHsSrvCb", "pfnStateHsShaderCb",
    "pfnStateHsSamplerCb", "pfnStateHsConstBufCb", "pfnStateDsSrvCb", "pfnStateDsShaderCb",
    "pfnStateDsSamplerCb", "pfnStateDsConstBufCb", "pfnPerformAmortizedProcessingCb", "pfnStateCsSrvCb",
    "pfnStateCsUavCb", "pfnStateCsShaderCb", "pfnStateCsSamplerCb", "pfnStateCsConstBufCb",
    "pfnCreateContextCb", "pfnCreateContextVirtualCb", "pfnShaderCacheGetValueCb", "pfnShaderCacheStoreValueCb",
    "pfnShaderCacheAddRefCb", "pfnShaderCacheReleaseCb", "pfnQueryScanoutCapsCb",
};

static const char *const g_dxgi_names[] = {
    "pfnPresentCb", "pfnPresentMultiplaneOverlayCb", "pfnPresentMultiplaneOverlay1Cb", "pfnSubmitPresentBltToHwQueueCb",
    "pfnSubmitPresentToHwQueueCb",
};
