/*
==============================================================================
LLVM Release License
==============================================================================
University of Illinois/NCSA
Open Source License

Copyright (c) 2003-2015 University of Illinois at Urbana-Champaign.
All rights reserved.

Developed by:

    LLVM Team

    University of Illinois at Urbana-Champaign

    http://llvm.org

Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal with
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies
of the Software, and to permit persons to whom the Software is furnished to do
so, subject to the following conditions:

    * Redistributions of source code must retain the above copyright notice,
      this list of conditions and the following disclaimers.

    * Redistributions in binary form must reproduce the above copyright notice,
      this list of conditions and the following disclaimers in the
      documentation and/or other materials provided with the distribution.

    * Neither the names of the LLVM Team, University of Illinois at
      Urbana-Champaign, nor the names of its contributors may be used to
      endorse or promote products derived from this Software without specific
      prior written permission.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS
FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL THE
CONTRIBUTORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS WITH THE
SOFTWARE.
*/

// Unmodified Microsoft DirectXShaderCompiler projects/dxilconv/test/dxbc2dxil/cs1.dxbc.
pub const COMPUTE_RAW: &[u8] = include_bytes!("dxbc_fxc/compute_raw.dxbc");

// Unmodified Microsoft DirectXShaderCompiler projects/dxilconv/test/dxbc2dxil/cbuffer3.50.dxbc.
pub const RELATIVE_CONSTANTS: &[u8] = include_bytes!("dxbc_fxc/relative_constants.dxbc");

// Unmodified Microsoft DirectXShaderCompiler projects/dxilconv/test/dxbc2dxil/indexabletemp1.dxbc.
pub const INDEXABLE_TEMP: &[u8] = include_bytes!("dxbc_fxc/indexable_temp.dxbc");

// Unmodified Microsoft DirectXShaderCompiler projects/dxilconv/test/dxbc2dxil/loop1.dxbc.
pub const LOOP: &[u8] = include_bytes!("dxbc_fxc/loop.dxbc");

// Unmodified Microsoft DirectXShaderCompiler projects/dxilconv/test/dxbc2dxil/sample1.dxbc.
pub const SAMPLE: &[u8] = include_bytes!("dxbc_fxc/sample.dxbc");

// Unmodified Microsoft DirectXShaderCompiler projects/dxilconv/test/dxbc2dxil/bad_ftoi.dxbc.
pub const FLOAT_TO_INTEGER: &[u8] = include_bytes!("dxbc_fxc/float_to_integer.dxbc");

// Unmodified Microsoft DirectXShaderCompiler projects/dxilconv/test/dxbc2dxil/cs2.dxbc.
pub const WORKGROUP_SHARED: &[u8] = include_bytes!("dxbc_fxc/workgroup_shared.dxbc");

// Unmodified Microsoft DirectXShaderCompiler projects/dxilconv/test/dxbc2dxil/cs4.dxbc.
pub const WORKGROUP_ATOMICS: &[u8] = include_bytes!("dxbc_fxc/workgroup_atomics.dxbc");

// Unmodified Microsoft DirectXShaderCompiler projects/dxilconv/test/dxbc2dxil/ds1.dxbc.
pub const DOMAIN: &[u8] = include_bytes!("dxbc_fxc/domain.dxbc");

// Unmodified Microsoft DirectXShaderCompiler projects/dxilconv/test/dxbc2dxil/hs2.dxbc.
pub const HULL: &[u8] = include_bytes!("dxbc_fxc/hull.dxbc");

// Microsoft DirectXShaderCompiler, projects/dxilconv/test/dxbc2dxil/interface1.dxbc.
pub const INTERFACE_ARRAY: &[u8] = include_bytes!("dxbc_fxc/interface1.dxbc");

// Microsoft DirectXShaderCompiler, projects/dxilconv/test/dxbc2dxil/icb1.dxbc.
pub const IMMEDIATE_CONSTANT_BUFFER: &[u8] = include_bytes!("dxbc_fxc/icb1.dxbc");
