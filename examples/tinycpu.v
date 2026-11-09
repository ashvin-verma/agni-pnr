// Tiny picorv32-interface CPU stand-in for sim-cpu / sim-cpu-mc: runs the
// testbench_ez behaviour (init mem[0x3fc]=0, then forever read it, add 1,
// write it back) over the native valid/ready bus. 8-bit datapath.
module tinycpu(
    input clk,
    input resetn,
    output reg mem_valid,
    input mem_ready,
    output [31:0] mem_addr,
    output [31:0] mem_wdata,
    output [3:0] mem_wstrb,
    input [31:0] mem_rdata,
    output reg trap
);
    reg [1:0] st;        // 0: init write, 1: read, 2: write back
    reg [7:0] wd;
    reg w;               // current access is a write
    // addr 0x3fc = bits 9..2 set. The address bits are a registered
    // copy of resetn (ff once out of reset) so no output is a synthesis-
    // time constant; valid drops for a cycle after every transfer.
    reg [9:2] a;
    assign mem_addr = {22'b0, a, 2'b0};
    assign mem_wdata = {24'b0, wd};
    assign mem_wstrb = {4{w & mem_valid}};
    always @(posedge clk) begin
        a <= {8{resetn}};
        if (!resetn) begin
            st <= 0; wd <= 0; w <= 1; mem_valid <= 0; trap <= 0;
        end else begin
            trap <= trap | (st == 3);
            if (!mem_valid) mem_valid <= 1;
            else if (mem_ready) begin
                mem_valid <= 0;
                case (st)
                    0: begin st <= 1; w <= 0; end
                    1: begin st <= 2; w <= 1; wd <= mem_rdata[7:0] + 8'd1; end
                    default: begin st <= 1; w <= 0; end
                endcase
            end
        end
    end
endmodule
