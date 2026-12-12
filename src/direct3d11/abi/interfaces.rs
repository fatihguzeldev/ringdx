macro_rules! interfaces {
    ($($name:ident = ($windows:literal, $id:literal, $slots:literal, $parent:ident)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub enum Interface {
            Unknown,
            $($name,)+
        }

        impl Interface {
            pub const ALL: &'static [Self] = &[Self::Unknown, $(Self::$name,)+];

            pub fn windows_name(self) -> &'static str {
                match self {
                    Self::Unknown => "IUnknown",
                    $(Self::$name => $windows,)+
                }
            }

            pub fn iid(self) -> [u8; 16] {
                let value: u128 = match self {
                    Self::Unknown => 0x0000_0000_0000_0000_c000_0000_0000_0046,
                    $(Self::$name => $id,)+
                };
                let mut bytes = value.to_be_bytes();
                bytes[..4].reverse();
                bytes[4..6].reverse();
                bytes[6..8].reverse();
                bytes
            }

            pub fn from_iid(iid: &[u8; 16]) -> Option<Self> {
                Self::ALL.iter().copied().find(|interface| interface.iid() == *iid)
            }

            pub fn slots(self) -> u32 {
                match self {
                    Self::Unknown => 3,
                    $(Self::$name => $slots,)+
                }
            }

            pub(super) fn base(self) -> Option<Self> {
                Some(match self {
                    Self::Unknown => return None,
                    $(Self::$name => Self::$parent,)+
                })
            }

            pub fn derives(self, ancestor: Self) -> bool {
                std::iter::successors(Some(self), |interface| interface.base())
                    .any(|interface| interface == ancestor)
            }
        }
    };
}

interfaces! {
    Object12 = ("ID3D12Object", 0xc4fec28f_7966_4e95_9f94_f431cb56c3b8, 7, Unknown),
    DeviceChild12 = ("ID3D12DeviceChild", 0x905db94b_a00c_4140_9df5_2b64ca9ea357, 8, Object12),
    Pageable12 = ("ID3D12Pageable", 0x63ee58fb_1268_4835_86da_f008ce62f0d6, 8, DeviceChild12),
    Device12 = ("ID3D12Device", 0x189819f1_1db6_4b57_be54_1821339b85f7, 44, Object12),
    Device12_1 = ("ID3D12Device1", 0x77acce80_638e_4e65_8895_c1f23386863e, 47, Device12),
    CommandQueue12 = ("ID3D12CommandQueue", 0x0ec870a6_5d7e_4c22_8cfc_5baae07616ed, 19, Pageable12),
    Fence12 = ("ID3D12Fence", 0x0a753dcf_c4d8_4b91_adf6_be5a60d95a76, 11, Pageable12),
    Fence12_1 = ("ID3D12Fence1", 0x433685fe_e22b_4ca0_a8db_b5b4f4dd0e4a, 12, Fence12),
    Resource12 = ("ID3D12Resource", 0x696442be_a72e_4059_bc79_5b5c98040fad, 15, Pageable12),
    CommandAllocator12 = ("ID3D12CommandAllocator", 0x6102dee4_af59_4b09_b999_b44d73f09b24, 9, Pageable12),
    CommandList12 = ("ID3D12CommandList", 0x7116d91c_e7e4_47ce_b8c6_ec8168f437e5, 9, DeviceChild12),
    GraphicsCommandList12 = ("ID3D12GraphicsCommandList", 0x5b160d0f_ac1b_4185_8ba8_b3ae42a5a455, 60, CommandList12),
    CommandSignature12 = ("ID3D12CommandSignature", 0xc36a797c_ec80_4f0a_8985_a7b2475082d1, 8, Pageable12),
    DescriptorHeap12 = ("ID3D12DescriptorHeap", 0x8efb471d_616c_4f49_90f7_127bb763fa51, 11, Pageable12),
    Heap12 = ("ID3D12Heap", 0x6b3b2502_6e51_45b3_90ee_9884265e8df3, 9, Pageable12),
    PipelineState12 = ("ID3D12PipelineState", 0x765a30f3_f624_4c6f_a828_ace948622445, 9, Pageable12),
    RootSignature12 = ("ID3D12RootSignature", 0xc54a6b66_72df_4ee8_8be5_a946a1429214, 8, DeviceChild12),
    DeviceChild = ("ID3D11DeviceChild", 0x1841_e5c8_16b0_489b_bcc8_44cf_b0d5_deae, 7, Unknown),
    DepthStencilState = ("ID3D11DepthStencilState", 0x0382_3efb_8d8f_4e1c_9aa2_f64b_b2cb_fdf1, 8, DeviceChild),
    BlendState = ("ID3D11BlendState", 0x75b6_8faa_347d_4159_8f45_a064_0f01_cd9a, 8, DeviceChild),
    BlendState1 = ("ID3D11BlendState1", 0xcc86_fabe_da55_401d_85e7_e3c9_de28_77e9, 9, BlendState),
    RasterizerState = ("ID3D11RasterizerState", 0x9bb4_ab81_ab1a_4d8f_b506_fc04_200b_6ee7, 8, DeviceChild),
    RasterizerState1 = ("ID3D11RasterizerState1", 0x1217_d7a6_5039_418c_b042_9cbe_256a_fd6e, 9, RasterizerState),
    RasterizerState2 = ("ID3D11RasterizerState2", 0x6fbd_02fb_209f_46c4_b059_2ed1_5586_a6ac, 10, RasterizerState1),
    Resource = ("ID3D11Resource", 0xdc8e_63f3_d12b_4952_b47b_5e45_026a_862d, 10, DeviceChild),
    Buffer = ("ID3D11Buffer", 0x4857_0b85_d1ee_4fcd_a250_eb35_0722_b037, 11, Resource),
    Texture1D = ("ID3D11Texture1D", 0xf8fb_5c27_c6b3_4f75_a4c8_439a_f2ef_564c, 11, Resource),
    Texture2D = ("ID3D11Texture2D", 0x6f15_aaf2_d208_4e89_9ab4_4895_35d3_4f9c, 11, Resource),
    Texture3D = ("ID3D11Texture3D", 0x037e_866e_f56d_4357_a8af_9dab_be6e_250e, 11, Resource),
    Texture2D1 = ("ID3D11Texture2D1", 0x5121_8251_1e33_4617_9ccb_4d3a_4367_e7bb, 12, Texture2D),
    Texture3D1 = ("ID3D11Texture3D1", 0x0c71_1683_2853_4846_9bb0_f3e6_0639_e46a, 12, Texture3D),
    View = ("ID3D11View", 0x839d_1216_bb2e_412b_b7f4_a9db_ebe0_8ed1, 8, DeviceChild),
    ShaderResourceView = ("ID3D11ShaderResourceView", 0xb0e0_6fe0_8192_4e1a_b1ca_36d7_4147_10b2, 9, View),
    RenderTargetView = ("ID3D11RenderTargetView", 0xdfdb_a067_0b8d_4865_875b_d7b4_516c_c164, 9, View),
    DepthStencilView = ("ID3D11DepthStencilView", 0x9fda_c92a_1876_48c3_afad_25b9_4f84_a9b6, 9, View),
    UnorderedAccessView = ("ID3D11UnorderedAccessView", 0x28ac_f509_7f5c_48f6_8611_f316_010a_6380, 9, View),
    ShaderResourceView1 = ("ID3D11ShaderResourceView1", 0x9130_8b87_9040_411d_8c67_c392_53ce_3802, 10, ShaderResourceView),
    RenderTargetView1 = ("ID3D11RenderTargetView1", 0xffbe_2e23_f011_418a_ac56_5cee_d7c5_b94b, 10, RenderTargetView),
    UnorderedAccessView1 = ("ID3D11UnorderedAccessView1", 0x7b3b_6153_a886_4544_ab37_6537_c850_0403, 10, UnorderedAccessView),
    VertexShader = ("ID3D11VertexShader", 0x3b30_1d64_d678_4289_8897_22f8_928b_72f3, 7, DeviceChild),
    HullShader = ("ID3D11HullShader", 0x8e5c_6061_628a_4c8e_8264_bbe4_5cb3_d5dd, 7, DeviceChild),
    DomainShader = ("ID3D11DomainShader", 0xf582_c508_0f36_490c_9977_31ee_ce26_8cfa, 7, DeviceChild),
    GeometryShader = ("ID3D11GeometryShader", 0x3832_5b96_effb_4022_ba02_2e79_5b70_275c, 7, DeviceChild),
    PixelShader = ("ID3D11PixelShader", 0xea82_e40d_51dc_4f33_93d4_db7c_9125_ae8c, 7, DeviceChild),
    ComputeShader = ("ID3D11ComputeShader", 0x4f5b_196e_c2bd_495e_bd01_1fde_d38e_4969, 7, DeviceChild),
    InputLayout = ("ID3D11InputLayout", 0xe481_9ddc_4cf0_4025_bd26_5de8_2a3e_07b7, 7, DeviceChild),
    SamplerState = ("ID3D11SamplerState", 0xda6f_ea51_564c_4487_9810_f0d0_f9b4_e3a5, 8, DeviceChild),
    Asynchronous = ("ID3D11Asynchronous", 0x4b35_d0cd_1e15_4258_9c98_1b13_33f6_dd3b, 8, DeviceChild),
    Query = ("ID3D11Query", 0xd6c0_0747_87b7_425e_b84d_44d1_0856_0afd, 9, Asynchronous),
    Query1 = ("ID3D11Query1", 0x631b_4766_36dc_461d_8db6_c47e_13e6_0916, 10, Query),
    Predicate = ("ID3D11Predicate", 0x9eb5_76dd_9f77_4d86_81aa_8bab_5fe4_90e2, 9, Query),
    Counter = ("ID3D11Counter", 0x6e8c_49fb_a371_4770_b440_2908_6022_b741, 9, Asynchronous),
    ClassInstance = ("ID3D11ClassInstance", 0xa6cd_7faa_b0b7_4a2f_9436_8662_a657_97cb, 11, DeviceChild),
    ClassLinkage = ("ID3D11ClassLinkage", 0xddf5_7cba_9543_46e4_a12b_f207_a0fe_7fed, 9, DeviceChild),
    CommandList = ("ID3D11CommandList", 0xa24b_c4d1_769e_43f7_8013_98ff_566c_18e2, 8, DeviceChild),
    DeviceContext = ("ID3D11DeviceContext", 0xc0bf_a96c_e089_44fb_8eaf_26f8_7961_90da, 115, DeviceChild),
    Device = ("ID3D11Device", 0xdb6f_6ddb_ac77_4e88_8253_819d_f9bb_f140, 43, Unknown),
    DeviceContextState = ("ID3DDeviceContextState", 0x5c1e_0d8a_7c23_48f9_8c59_a929_58ce_ff11, 7, DeviceChild),
    Device1 = ("ID3D11Device1", 0xa04b_fb29_08ef_43d6_a49c_a9bd_bdcb_e686, 50, Device),
    DeviceContext1 = ("ID3D11DeviceContext1", 0xbb2c_6faa_b5fb_4082_8e6b_388b_8cfa_90e1, 134, DeviceContext),
    Device2 = ("ID3D11Device2", 0x9d06_dffa_d1e5_4d07_83a8_1bb1_23f2_f841, 54, Device1),
    DeviceContext2 = ("ID3D11DeviceContext2", 0x420d_5b32_b90c_4da4_bef0_359f_6a24_a83a, 144, DeviceContext1),
    Device3 = ("ID3D11Device3", 0xa05c_8c37_d2c6_4732_b3a0_9ce0_b0dc_9ae6, 65, Device2),
    DeviceContext3 = ("ID3D11DeviceContext3", 0xb4e3_c01d_e79e_4637_91b2_510e_9f4c_9b8f, 147, DeviceContext2),
    Device4 = ("ID3D11Device4", 0x8992_ab71_02e6_4b8d_ba48_b056_dcda_42c4, 67, Device3),
    On12 = ("ID3D11On12Device", 0x85611e73_70a9_490e_9614_a9e302777904, 6, Unknown),
    On12_1 = ("ID3D11On12Device1", 0xbdb64df4_ea2f_4c70_b861_aaab1258bb5d, 7, On12),
    On12_2 = ("ID3D11On12Device2", 0xdc90f331_4740_43fa_866e_67f12cb58223, 9, On12_1),
    Device5 = ("ID3D11Device5", 0x8ffd_e202_a0e7_45df_9e01_e837_801b_5ea0, 69, Device4),
    DeviceContext4 = ("ID3D11DeviceContext4", 0x9176_00da_f58c_4c33_98d8_3e15_b390_fa24, 149, DeviceContext3),
    Fence = ("ID3D11Fence", 0xaffd_e9d1_1df7_4bb7_8a34_0f46_251d_ab80, 10, DeviceChild),
    D3d10DeviceChild = ("ID3D10DeviceChild", 0x9b7e_4c00_342c_4106_a19f_4f27_04f6_89f0, 7, Unknown),
    D3d10DepthStencilState = ("ID3D10DepthStencilState", 0x2b4b_1cc8_a4ad_41f8_8322_ca86_fc3e_c675, 8, D3d10DeviceChild),
    D3d10BlendState = ("ID3D10BlendState", 0xedad_8d19_8a35_4d6d_8566_2ea2_76cd_e161, 8, D3d10DeviceChild),
    D3d10RasterizerState = ("ID3D10RasterizerState", 0xa2a0_7292_89af_4345_be2e_c53d_9fbb_6e9f, 8, D3d10DeviceChild),
    D3d10Resource = ("ID3D10Resource", 0x9b7e_4c01_342c_4106_a19f_4f27_04f6_89f0, 10, D3d10DeviceChild),
    D3d10Buffer = ("ID3D10Buffer", 0x9b7e_4c02_342c_4106_a19f_4f27_04f6_89f0, 13, D3d10Resource),
    D3d10Texture1D = ("ID3D10Texture1D", 0x9b7e_4c03_342c_4106_a19f_4f27_04f6_89f0, 13, D3d10Resource),
    D3d10Texture2D = ("ID3D10Texture2D", 0x9b7e_4c04_342c_4106_a19f_4f27_04f6_89f0, 13, D3d10Resource),
    D3d10Texture3D = ("ID3D10Texture3D", 0x9b7e_4c05_342c_4106_a19f_4f27_04f6_89f0, 13, D3d10Resource),
    D3d10View = ("ID3D10View", 0xc902_b03f_60a7_49ba_9936_2a3a_b37a_7e33, 8, D3d10DeviceChild),
    D3d10ShaderResourceView = ("ID3D10ShaderResourceView", 0x9b7e_4c07_342c_4106_a19f_4f27_04f6_89f0, 9, D3d10View),
    D3d10RenderTargetView = ("ID3D10RenderTargetView", 0x9b7e_4c08_342c_4106_a19f_4f27_04f6_89f0, 9, D3d10View),
    D3d10DepthStencilView = ("ID3D10DepthStencilView", 0x9b7e_4c09_342c_4106_a19f_4f27_04f6_89f0, 9, D3d10View),
    D3d10VertexShader = ("ID3D10VertexShader", 0x9b7e_4c0a_342c_4106_a19f_4f27_04f6_89f0, 7, D3d10DeviceChild),
    D3d10GeometryShader = ("ID3D10GeometryShader", 0x6316_be88_54cd_4040_ab44_2046_1bc8_1f68, 7, D3d10DeviceChild),
    D3d10PixelShader = ("ID3D10PixelShader", 0x4968_b601_9d00_4cde_8346_8e7f_6758_19b6, 7, D3d10DeviceChild),
    D3d10InputLayout = ("ID3D10InputLayout", 0x9b7e_4c0b_342c_4106_a19f_4f27_04f6_89f0, 7, D3d10DeviceChild),
    D3d10SamplerState = ("ID3D10SamplerState", 0x9b7e_4c0c_342c_4106_a19f_4f27_04f6_89f0, 8, D3d10DeviceChild),
    D3d10Asynchronous = ("ID3D10Asynchronous", 0x9b7e_4c0d_342c_4106_a19f_4f27_04f6_89f0, 11, D3d10DeviceChild),
    D3d10Query = ("ID3D10Query", 0x9b7e_4c0e_342c_4106_a19f_4f27_04f6_89f0, 12, D3d10Asynchronous),
    D3d10Predicate = ("ID3D10Predicate", 0x9b7e_4c10_342c_4106_a19f_4f27_04f6_89f0, 12, D3d10Query),
    D3d10Counter = ("ID3D10Counter", 0x9b7e_4c11_342c_4106_a19f_4f27_04f6_89f0, 12, D3d10Asynchronous),
    D3d10Device = ("ID3D10Device", 0x9b7e_4c0f_342c_4106_a19f_4f27_04f6_89f0, 98, Unknown),
    D3d10Multithread = ("ID3D10Multithread", 0x9b7e_4e00_342c_4106_a19f_4f27_04f6_89f0, 7, Unknown),
    D3d10BlendState1 = ("ID3D10BlendState1", 0xedad_8d99_8a35_4d6d_8566_2ea2_76cd_e161, 9, D3d10BlendState),
    D3d10ShaderResourceView1 = ("ID3D10ShaderResourceView1", 0x9b7e_4c87_342c_4106_a19f_4f27_04f6_89f0, 10, D3d10ShaderResourceView),
    D3d10Device1 = ("ID3D10Device1", 0x9b7e_4c8f_342c_4106_a19f_4f27_04f6_89f0, 101, D3d10Device),
    DxCoreFactory = ("IDXCoreAdapterFactory", 0x78ee_5945_c36e_4b13_a669_005d_d11c_0f06, 8, Unknown),
    DxCoreFactory1 = ("IDXCoreAdapterFactory1", 0xd568_2e19_6d21_401c_827a_9a51_a4ea_35d7, 9, DxCoreFactory),
    DxCoreList = ("IDXCoreAdapterList", 0x526c_7776_40e9_459b_b711_f32a_d76d_fc28, 9, Unknown),
    DxCoreAdapter = ("IDXCoreAdapter", 0xf0db_4c7f_fe5a_42a2_bd62_f2a6_cf6f_c83e, 13, Unknown),
    DxCoreAdapter1 = ("IDXCoreAdapter1", 0xa078_3366_cfa3_43be_9d79_55b2_da97_c63c, 14, DxCoreAdapter),
    DxgiObject = ("IDXGIObject", 0xaec2_2fb8_76f3_4639_9be0_28eb_43a6_7a2e, 7, Unknown),
    DxgiDeviceSubObject = ("IDXGIDeviceSubObject", 0x3d3e_0379_f9de_4d58_bb6c_18d6_2992_f1a6, 8, DxgiObject),
    DxgiKeyedMutex = ("IDXGIKeyedMutex", 0x9d8e_1289_d7b3_465f_8126_250e_349a_f85d, 10, DxgiDeviceSubObject),
    DxgiResource = ("IDXGIResource", 0x035f_3ab4_482e_4e50_b41f_8a7f_8bd8_960b, 12, DxgiDeviceSubObject),
    DxgiResource1 = ("IDXGIResource1", 0x3096_1379_4609_4a41_998e_54fe_567e_e0c1, 14, DxgiResource),
    DxgiSurface = ("IDXGISurface", 0xcafc_b56c_6ac3_4889_bf47_9e23_bbd2_60ec, 11, DxgiDeviceSubObject),
    DxgiSurface1 = ("IDXGISurface1", 0x4ae6_3092_6327_4c1b_80ae_bfe1_2ea3_2b86, 13, DxgiSurface),
    DxgiSurface2 = ("IDXGISurface2", 0xaba4_96dd_b617_4cb8_a866_bc44_d7eb_1fa2, 14, DxgiSurface1),
    DxgiAdapter = ("IDXGIAdapter", 0x2411_e7e1_12ac_4ccf_bd14_9798_e853_4dc0, 10, DxgiObject),
    DxgiOutput = ("IDXGIOutput", 0xae02_eedb_c735_4690_8d52_5a8d_c202_13aa, 19, DxgiObject),
    DxgiOutput1 = ("IDXGIOutput1", 0x00cd_dea8_939b_4b83_a340_a685_2266_66cc, 23, DxgiOutput),
    DxgiOutputDuplication = ("IDXGIOutputDuplication", 0x191c_fac3_a341_470d_b26e_a864_f428_319c, 15, DxgiObject),
    DxgiSwapChain = ("IDXGISwapChain", 0x310d_36a0_d2e7_4c0a_aa04_6a9d_23b8_886a, 18, DxgiDeviceSubObject),
    DxgiFactory = ("IDXGIFactory", 0x7b71_66ec_21c7_44ae_b21a_c9ae_321a_e369, 12, DxgiObject),
    DxgiDevice = ("IDXGIDevice", 0x54ec_77fa_1377_44e6_8c32_88fd_5f44_c84c, 12, DxgiObject),
    DxgiFactory1 = ("IDXGIFactory1", 0x770a_ae78_f26f_4dba_a829_253c_83d1_b387, 14, DxgiFactory),
    DxgiFactory2 = ("IDXGIFactory2", 0x50c8_3a1c_e072_4c48_87b0_3630_fa36_a6d0, 25, DxgiFactory1),
    DxgiDisplayControl = ("IDXGIDisplayControl", 0xea9d_bf1a_c88e_4486_854a_98aa_0138_f30c, 5, Unknown),
    DxgiSwapChain1 = ("IDXGISwapChain1", 0x790a_45f7_0d42_4876_983a_0a55_cfe6_f4aa, 29, DxgiSwapChain),
    DxgiAdapter1 = ("IDXGIAdapter1", 0x2903_8f61_3839_4626_91fd_0868_7901_1a05, 11, DxgiAdapter),
    DxgiAdapter2 = ("IDXGIAdapter2", 0x0aa1_ae0a_fa0e_4b84_8644_e05f_f8e5_acb5, 12, DxgiAdapter1),
    DxgiDevice1 = ("IDXGIDevice1", 0x77db_970f_6276_48ba_ba28_0701_43b4_392c, 14, DxgiDevice),
    DxgiDevice2 = ("IDXGIDevice2", 0x0500_8617_fbfd_4051_a790_1448_84b4_f6a9, 17, DxgiDevice1),
    DxgiFactory3 = ("IDXGIFactory3", 0x2548_3823_cd46_4c7d_86ca_47aa_95b8_37bd, 26, DxgiFactory2),
    DxgiDevice3 = ("IDXGIDevice3", 0x6007_896c_3244_4afd_bf18_a6d3_beda_5023, 18, DxgiDevice2),
    DxgiSwapChain2 = ("IDXGISwapChain2", 0xa8be_2ac4_199f_4946_b331_7959_9fb9_8de7, 36, DxgiSwapChain1),
    DxgiOutput2 = ("IDXGIOutput2", 0x595e_39d1_2724_4663_99b1_da96_9de2_8364, 24, DxgiOutput1),
    DxgiOutput3 = ("IDXGIOutput3", 0x8a6b_b301_7e7e_41f4_a8e0_5b32_f7f9_9b18, 25, DxgiOutput2),
    DxgiSwapChain3 = ("IDXGISwapChain3", 0x94d9_9bdb_f1f8_4ab0_b236_7da0_170e_dab1, 40, DxgiSwapChain2),
    DxgiOutput4 = ("IDXGIOutput4", 0xdc7d_ca35_2196_414d_9f53_6178_8403_2a60, 26, DxgiOutput3),
    DxgiFactory4 = ("IDXGIFactory4", 0x1bc6_ea02_ef36_464f_bf0c_21ca_39e5_168a, 28, DxgiFactory3),
    DxgiAdapter3 = ("IDXGIAdapter3", 0x6459_67a4_1392_4310_a798_8053_ce3e_93fd, 18, DxgiAdapter2),
    DxgiOutput5 = ("IDXGIOutput5", 0x80a0_7424_ab52_42eb_833c_0c42_fd28_2d98, 27, DxgiOutput4),
    DxgiSwapChain4 = ("IDXGISwapChain4", 0x3d58_5d5a_bd4a_489e_b1f4_3dbc_b645_2ffb, 41, DxgiSwapChain3),
    DxgiDevice4 = ("IDXGIDevice4", 0x95b4_f95f_d8da_4ca4_9ee6_3b76_d596_8a10, 20, DxgiDevice3),
    DxgiFactory5 = ("IDXGIFactory5", 0x7632_e1f5_ee65_4dca_87fd_84cd_75f8_838d, 29, DxgiFactory4),
    DxgiAdapter4 = ("IDXGIAdapter4", 0x3c8d_99d1_4fbf_4181_a82c_af66_bf7b_d24e, 19, DxgiAdapter3),
    DxgiOutput6 = ("IDXGIOutput6", 0x0683_46e8_aaec_4b84_add7_137f_513f_77a1, 29, DxgiOutput5),
    DxgiFactory6 = ("IDXGIFactory6", 0xc1b6_694f_ff09_44a9_b03c_7790_0a0a_1d17, 30, DxgiFactory5),
    DxgiFactory7 = ("IDXGIFactory7", 0xa496_6eed_76db_44da_84c1_ee9a_7afb_20a8, 32, DxgiFactory6),
    DxgiAdapter5 = ("IDXGIAdapter5", 0x9464_643c_c95b_4674_8a7d_ee05_48e8_c022, 22, DxgiAdapter4),
    DxgiSwapChain5 = ("IDXGISwapChain5", 0x9086_bf22_9338_43bb_87ce_7790_b643_8a7f, 44, DxgiSwapChain4),
    DxgiFactory8 = ("IDXGIFactory8", 0x693c_45c1_39a7_4c1f_bdd3_d9a3_229b_8321, 35, DxgiFactory7),
    DxgiFactoryMedia2 = ("IDXGIFactoryMedia2", 0x98ec_0b90_2b18_42a6_9fcf_43b4_6f65_4022, 6, DxgiFactoryMedia),
    DxgiFactoryMedia = ("IDXGIFactoryMedia", 0x41e7_d1f2_a591_4f7b_a2e5_fa9c_843e_1c12, 5, Unknown),
    DxgiSwapChainMedia = ("IDXGISwapChainMedia", 0xdd95_b90b_f05f_4f6a_bd65_25bf_b264_bd84, 6, Unknown),
    DxgiDecodeSwapChain = ("IDXGIDecodeSwapChain", 0x2633_066b_4514_4c7a_8fd8_12ea_9805_9d18, 12, Unknown),
}

macro_rules! method_slots {
    ($name:ident { $($method:ident = $slot:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr(u32)]
        pub enum $name {
            $($method = $slot,)+
        }

        impl $name {
            pub fn from_slot(slot: u32) -> Option<Self> {
                Some(match slot {
                    $($slot => Self::$method,)+
                    _ => return None,
                })
            }
        }
    };
}

method_slots! {
    DeviceMethod {
        QueryInterface = 0,
        AddRef = 1,
        Release = 2,
        CreateBuffer = 3,
        CreateTexture1D = 4,
        CreateTexture2D = 5,
        CreateTexture3D = 6,
        CreateShaderResourceView = 7,
        CreateUnorderedAccessView = 8,
        CreateRenderTargetView = 9,
        CreateDepthStencilView = 10,
        CreateInputLayout = 11,
        CreateVertexShader = 12,
        CreateGeometryShader = 13,
        CreateGeometryShaderWithStreamOutput = 14,
        CreatePixelShader = 15,
        CreateHullShader = 16,
        CreateDomainShader = 17,
        CreateComputeShader = 18,
        CreateClassLinkage = 19,
        CreateBlendState = 20,
        CreateDepthStencilState = 21,
        CreateRasterizerState = 22,
        CreateSamplerState = 23,
        CreateQuery = 24,
        CreatePredicate = 25,
        CreateCounter = 26,
        CreateDeferredContext = 27,
        OpenSharedResource = 28,
        CheckFormatSupport = 29,
        CheckMultisampleQualityLevels = 30,
        CheckCounterInfo = 31,
        CheckCounter = 32,
        CheckFeatureSupport = 33,
        GetPrivateData = 34,
        SetPrivateData = 35,
        SetPrivateDataInterface = 36,
        GetFeatureLevel = 37,
        GetCreationFlags = 38,
        GetDeviceRemovedReason = 39,
        GetImmediateContext = 40,
        SetExceptionMode = 41,
        GetExceptionMode = 42,
    }
}

method_slots! {
    ContextMethod {
        QueryInterface = 0,
        AddRef = 1,
        Release = 2,
        GetDevice = 3,
        GetPrivateData = 4,
        SetPrivateData = 5,
        SetPrivateDataInterface = 6,
        VSSetConstantBuffers = 7,
        PSSetShaderResources = 8,
        PSSetShader = 9,
        PSSetSamplers = 10,
        VSSetShader = 11,
        DrawIndexed = 12,
        Draw = 13,
        Map = 14,
        Unmap = 15,
        PSSetConstantBuffers = 16,
        IASetInputLayout = 17,
        IASetVertexBuffers = 18,
        IASetIndexBuffer = 19,
        DrawIndexedInstanced = 20,
        DrawInstanced = 21,
        GSSetConstantBuffers = 22,
        GSSetShader = 23,
        IASetPrimitiveTopology = 24,
        VSSetShaderResources = 25,
        VSSetSamplers = 26,
        Begin = 27,
        End = 28,
        GetData = 29,
        SetPredication = 30,
        GSSetShaderResources = 31,
        GSSetSamplers = 32,
        OMSetRenderTargets = 33,
        OMSetRenderTargetsAndUnorderedAccessViews = 34,
        OMSetBlendState = 35,
        OMSetDepthStencilState = 36,
        SOSetTargets = 37,
        DrawAuto = 38,
        DrawIndexedInstancedIndirect = 39,
        DrawInstancedIndirect = 40,
        Dispatch = 41,
        DispatchIndirect = 42,
        RSSetState = 43,
        RSSetViewports = 44,
        RSSetScissorRects = 45,
        CopySubresourceRegion = 46,
        CopyResource = 47,
        UpdateSubresource = 48,
        CopyStructureCount = 49,
        ClearRenderTargetView = 50,
        ClearUnorderedAccessViewUint = 51,
        ClearUnorderedAccessViewFloat = 52,
        ClearDepthStencilView = 53,
        GenerateMips = 54,
        SetResourceMinLOD = 55,
        GetResourceMinLOD = 56,
        ResolveSubresource = 57,
        ExecuteCommandList = 58,
        HSSetShaderResources = 59,
        HSSetShader = 60,
        HSSetSamplers = 61,
        HSSetConstantBuffers = 62,
        DSSetShaderResources = 63,
        DSSetShader = 64,
        DSSetSamplers = 65,
        DSSetConstantBuffers = 66,
        CSSetShaderResources = 67,
        CSSetUnorderedAccessViews = 68,
        CSSetShader = 69,
        CSSetSamplers = 70,
        CSSetConstantBuffers = 71,
        VSGetConstantBuffers = 72,
        PSGetShaderResources = 73,
        PSGetShader = 74,
        PSGetSamplers = 75,
        VSGetShader = 76,
        PSGetConstantBuffers = 77,
        IAGetInputLayout = 78,
        IAGetVertexBuffers = 79,
        IAGetIndexBuffer = 80,
        GSGetConstantBuffers = 81,
        GSGetShader = 82,
        IAGetPrimitiveTopology = 83,
        VSGetShaderResources = 84,
        VSGetSamplers = 85,
        GetPredication = 86,
        GSGetShaderResources = 87,
        GSGetSamplers = 88,
        OMGetRenderTargets = 89,
        OMGetRenderTargetsAndUnorderedAccessViews = 90,
        OMGetBlendState = 91,
        OMGetDepthStencilState = 92,
        SOGetTargets = 93,
        RSGetState = 94,
        RSGetViewports = 95,
        RSGetScissorRects = 96,
        HSGetShaderResources = 97,
        HSGetShader = 98,
        HSGetSamplers = 99,
        HSGetConstantBuffers = 100,
        DSGetShaderResources = 101,
        DSGetShader = 102,
        DSGetSamplers = 103,
        DSGetConstantBuffers = 104,
        CSGetShaderResources = 105,
        CSGetUnorderedAccessViews = 106,
        CSGetShader = 107,
        CSGetSamplers = 108,
        CSGetConstantBuffers = 109,
        ClearState = 110,
        Flush = 111,
        GetType = 112,
        GetContextFlags = 113,
        FinishCommandList = 114,
    }
}

method_slots! {
    SwapChainMethod {
        QueryInterface = 0,
        AddRef = 1,
        Release = 2,
        SetPrivateData = 3,
        SetPrivateDataInterface = 4,
        GetPrivateData = 5,
        GetParent = 6,
        GetDevice = 7,
        Present = 8,
        GetBuffer = 9,
        SetFullscreenState = 10,
        GetFullscreenState = 11,
        GetDesc = 12,
        ResizeBuffers = 13,
        ResizeTarget = 14,
        GetContainingOutput = 15,
        GetFrameStatistics = 16,
        GetLastPresentCount = 17,
    }
}
