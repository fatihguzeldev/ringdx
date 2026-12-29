; Assemble with Microsoft IDxcAssembler::AssembleToContainer and validate with dxv.
; Linear byte addressing, including a wide read across a register boundary.
target datalayout = "e-m:e-p:32:32-i1:32-i8:32-i16:32-i32:32-i64:64-f16:32-f32:32-f64:64-n8:16:32:64"
target triple = "dxil-ms-dx"

%dx.types.Handle = type { i8* }
%dx.types.ResRet.i32 = type { i32, i32, i32, i32, i32 }
%"class.StructuredBuffer<unsigned int>" = type { i32 }
%"class.RWStructuredBuffer<unsigned int>" = type { i32 }

%C = type { [16 x i32] }


define void @main() {
  %1 = call %dx.types.Handle @dx.op.createHandle(i32 57, i8 1, i32 0, i32 0, i1 false)
  %2 = call %dx.types.Handle @dx.op.createHandle(i32 57, i8 0, i32 0, i32 0, i1 false)
  %3 = call i32 @dx.op.flattenedThreadIdInGroup.i32(i32 96)
  %4 = call %dx.types.ResRet.i32 @dx.op.bufferLoad.i32(i32 68, %dx.types.Handle %2, i32 %3, i32 0)
  %5 = extractvalue %dx.types.ResRet.i32 %4, 0
  %cb = call %dx.types.Handle @dx.op.createHandle(i32 57, i8 2, i32 0, i32 0, i1 false)
  %offset = mul i32 %3, 4
  %value = call i32 @dx.op.cbufferLoad.i32(i32 58, %dx.types.Handle %cb, i32 %offset, i32 4)
  %pair = call i64 @dx.op.cbufferLoad.i64(i32 58, %dx.types.Handle %cb, i32 %offset, i32 4)
  %hi = lshr i64 %pair, 32
  %word = trunc i64 %hi to i32
  %unaligned = call i32 @dx.op.cbufferLoad.i32(i32 58, %dx.types.Handle %cb, i32 %3, i32 1)
  %sum = add i32 %value, %5
  %pair_sum = xor i32 %sum, %word
  %answer = add i32 %pair_sum, %unaligned
  call void @dx.op.bufferStore.i32(i32 69, %dx.types.Handle %1, i32 %3, i32 0, i32 %answer, i32 undef, i32 undef, i32 undef, i8 1)
  ret void
}

declare i64 @dx.op.cbufferLoad.i64(i32, %dx.types.Handle, i32, i32) #1
declare i32 @dx.op.cbufferLoad.i32(i32, %dx.types.Handle, i32, i32) #1
declare i32 @dx.op.flattenedThreadIdInGroup.i32(i32) #0

declare %dx.types.Handle @dx.op.createHandle(i32, i8, i32, i32, i1) #1

declare void @dx.op.bufferStore.i32(i32, %dx.types.Handle, i32, i32, i32, i32, i32, i32, i8) #2

declare %dx.types.ResRet.i32 @dx.op.bufferLoad.i32(i32, %dx.types.Handle, i32, i32) #1

attributes #0 = { nounwind readnone }
attributes #1 = { nounwind readonly }
attributes #2 = { nounwind }

!dx.version = !{!1}
!dx.valver = !{!2}
!dx.shaderModel = !{!3}
!dx.resources = !{!4}
!dx.entryPoints = !{!10}

!1 = !{i32 1, i32 0}
!2 = !{i32 1, i32 10}
!3 = !{!"cs", i32 6, i32 0}
!4 = !{!5, !8, !13, null}
!5 = !{!6}
!6 = !{i32 0, %"class.StructuredBuffer<unsigned int>"* undef, !"", i32 0, i32 0, i32 1, i32 12, i32 0, !7}
!7 = !{i32 1, i32 4}
!8 = !{!9}
!9 = !{i32 0, %"class.RWStructuredBuffer<unsigned int>"* undef, !"", i32 0, i32 0, i32 1, i32 12, i1 false, i1 false, i1 false, !7}
!10 = !{void ()* @main, !"main", null, !4, !11}
!11 = !{i32 0, i64 1048592, i32 4, !12}
!12 = !{i32 8, i32 1, i32 1}
!13 = !{!14}
!14 = !{i32 0, %C* undef, !"", i32 0, i32 0, i32 1, i32 64, null}
