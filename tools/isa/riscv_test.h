// Test environment for the official rv32ui sources on this harness:
// no name print, no interrupt, result through one write to 0x20000000.
#ifndef _ENV_AGNI_H
#define _ENV_AGNI_H

#define RVTEST_RV32U
#define TESTNUM x28

#define RVTEST_CODE_BEGIN	\
	.section .text.start;	\
	.global _start;		\
_start:

#define RVTEST_PASS		\
	lui	a0,0x20000;	\
	li	a1,123456789;	\
	sw	a1,0(a0);	\
9:	j	9b;

#define RVTEST_FAIL		\
	lui	a0,0x20000;	\
	sw	TESTNUM,0(a0);	\
9:	j	9b;

#define RVTEST_CODE_END
#define RVTEST_DATA_BEGIN .balign 4;
#define RVTEST_DATA_END

#endif
